//! The log of a group chat, and what it shows. Hermes numbers the events without gaps, so that none can get
//! lost or come twice, and older ones can be read when the user scrolls up.

use crate::{
    groups::{
        rooms::{Member, Room, clean, members},
        what_changed,
    },
    ids::{EventId, MemberId},
    transcript::one_line,
};
use anyhow::{Result, bail};
use gpui::SharedString;
use serde_json::Value;

/// How many events are read at once.
pub const PAGE: u64 = 200;

/// Who the messages come from that the official app and this one send.
const DESKTOP: &str = "desktop";

/// The key of the message that Hermes doesn't have yet.
pub const PENDING: u64 = u64::MAX;

/// More of an error than this helps nobody.
const MAX_ERROR: usize = 600;

/// How many tools are named, before there is only a count.
const MAX_TOOLS: usize = 4;

#[derive(Clone, Debug)]
pub struct Event {
    seq: u64,
    id: EventId,
    kind: String,
    actor: Value,
    payload: Value,
}

impl Event {
    fn parse(event: &Value) -> Option<Self> {
        Some(Self {
            seq: event["seq"].as_u64()?,
            id: EventId::new(event["event_id"].as_str()?),
            kind: event["kind"].as_str()?.to_owned(),
            actor: event["actor"].clone(),
            payload: event["payload"].clone(),
        })
    }

    fn text(&self, name: &str) -> &str {
        self.payload[name].as_str().unwrap_or_default()
    }
}

/// The events that were read, which follow each other.
#[derive(Default)]
pub struct Log {
    events: Vec<Event>,
    /// The number of the last event that was read, or of the one before the first.
    cursor: u64,
    /// How often the room changed its owner. The numbers start anew then.
    pub epoch: u64,
}

impl Log {
    /// Starts anew after an event.
    pub fn start(&mut self, epoch: u64, after: u64) {
        *self = Self { events: Vec::new(), cursor: after, epoch };
    }

    pub fn cursor(&self) -> u64 {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// The number of the event before the first one here. Older ones are left as long as it isn't zero.
    pub fn before(&self) -> u64 {
        self.events.first().map_or(self.cursor, |event| event.seq.saturating_sub(1))
    }

    /// Takes the events after the last one. Those that are here already are left out, and nothing is taken if
    /// one is missing.
    pub fn append(&mut self, page: &Value) -> Result<()> {
        let mut next = self.cursor;
        let mut new = Vec::new();
        for event in parse(page).into_iter().filter(|event| event.seq > self.cursor) {
            next += 1;
            if event.seq != next {
                bail!("Hermes left out a part of this group.");
            }
            new.push(event);
        }
        self.events.extend(new);
        self.cursor = next;
        Ok(())
    }

    /// Takes older events, which have to lead up to the first one here.
    pub fn prepend(&mut self, pages: &[Value]) -> Result<()> {
        let before = self.before();
        let older = pages.iter().flat_map(parse).filter(|event| event.seq <= before);
        let mut older: Vec<_> = older.collect();
        let follow = older.windows(2).all(|pair| pair[1].seq == pair[0].seq + 1);
        if !follow || older.last().is_none_or(|last| last.seq != before) {
            bail!("Hermes left out a part of this group.");
        }
        older.append(&mut self.events);
        self.events = older;
        Ok(())
    }

    /// The thread that the user wrote in last.
    pub fn thread(&self) -> Option<&str> {
        let message = self.events.iter().rev().find(|it| it.kind == "message.user" && is_own(it))?;
        Some(message.text("thread_id")).filter(|thread| !thread.is_empty())
    }

    /// Whether Hermes has a message of the user, which came after an event.
    pub fn has_message(&self, payload: &Value, after: u64) -> bool {
        let new = self.events.iter().rev().take_while(|event| event.seq > after);
        let mut own = new.filter(|event| event.kind == "message.user" && is_own(event));
        let is_same = |event: &Event| {
            event.payload["thread_id"] == payload["thread_id"]
                && event.text("text").trim() == payload["text"].as_str().unwrap_or_default()
                && file_ids(&event.payload).eq(file_ids(payload))
        };
        own.any(is_same)
    }

    /// The discussion that is paused at its limit, if the user can continue it. Hermes allows that `most` times.
    pub fn pause(&self, most: u64) -> Option<&str> {
        let is_pause = |event: &Event| event.kind == "room.activity" && event.text("status") == "bounded";
        let index = self.events.iter().rposition(is_pause)?;
        let pause = &self.events[index];
        let discussion = pause.text("discussion_event_id");
        let moves_on = |event: &Event| match event.kind.as_str() {
            "room.stop_requested" | "room.members_changed" | "room.disbanded" => true,
            "message.user" => event.text("thread_id") == pause.text("thread_id"),
            "room.continued" | "room.activity" => event.text("discussion_event_id") == discussion,
            _ => false,
        };
        let continued = self.events.iter().filter(|event| {
            event.kind == "room.continued" && event.text("discussion_event_id") == discussion
        });
        let is_open = !discussion.is_empty() && !self.events[index + 1..].iter().any(moves_on);
        (is_open && (continued.count() as u64) < most).then_some(discussion)
    }

    /// The agents that left the room. What they wrote before that is still theirs, and the event of when they left comes
    /// after it, so it is here too.
    pub fn former(&self, room: &Room) -> Vec<Member> {
        let changes = self.events.iter().rev().filter(|event| event.kind == "room.members_changed");
        let mut rows: Vec<Value> = Vec::new();
        for row in changes.flat_map(|it| [&it.payload["members"], &it.payload["previous_members"]]) {
            for row in row.as_array().into_iter().flatten() {
                if !rows.iter().any(|known| known["member_id"] == row["member_id"]) {
                    rows.push(row.clone());
                }
            }
        }
        // Read together with the others, they get letters that nobody else has.
        let mut all = members(&Value::Array(rows));
        all.retain(|member| room.member(&member.id).is_none());
        all
    }

    /// What the log shows. `paused` is the discussion that something else shows as paused.
    pub fn items(&self, room: &Room, paused: Option<&str>) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        let former = self.former(room);
        for (index, event) in self.events.iter().enumerate() {
            let is_continued = || {
                let id = event.text("discussion_event_id");
                let later = &self.events[index + 1..];
                later.iter().any(|it| it.kind == "room.continued" && it.text("discussion_event_id") == id)
            };
            if event.kind == "turn.tools" {
                let message = event.text("message_event_id");
                let is_of =
                    |item: &&mut Item| matches!(&item.kind, Kind::Member(it) if *it.event == *message);
                if let Some(Kind::Member(message)) =
                    items.iter_mut().rev().find(is_of).map(|item| &mut item.kind)
                {
                    message.tools = tools(&event.payload);
                }
                continue;
            }
            let Some(kind) = kind(event, room, &former, paused, is_continued) else { continue };
            let last = items.last().map(|item| &item.kind);
            // Hermes tries again and again to reach a member.
            if matches!(kind, Kind::Notice(_)) && last == Some(&kind) {
                continue;
            }
            let is_first = match (&kind, last) {
                (Kind::Member(new), Some(Kind::Member(last))) => new.member != last.member,
                _ => true,
            };
            items.push(Item { key: event.seq, is_first, kind });
        }
        items
    }
}

fn parse(page: &Value) -> Vec<Event> {
    page["events"].as_array().into_iter().flatten().filter_map(Event::parse).collect()
}

fn file_ids(payload: &Value) -> impl Iterator<Item = &Value> {
    payload["attachments"].as_array().into_iter().flatten().map(|file| &file["attachment_id"])
}

fn is_own(event: &Event) -> bool {
    event.actor["id"] == DESKTOP
}

/// An entry of the log as it is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The number of its event.
    pub key: u64,
    /// The entry before isn't from the same member.
    pub is_first: bool,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    User {
        text: SharedString,
        files: Vec<RoomFile>,
        /// Who wrote it, if that isn't the user in an app, such as a routine.
        from: Option<SharedString>,
    },
    Member(Message),
    /// One line about what happened.
    Notice(SharedString),
    Error(SharedString),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    event: EventId,
    pub member: MemberId,
    pub text: String,
    pub files: Vec<RoomFile>,
    /// The tools that it used, on one line.
    pub tools: Option<SharedString>,
}

/// A file of a message, which Hermes hands out by the message and its id.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomFile {
    pub event: EventId,
    pub id: String,
    pub name: SharedString,
    pub size: usize,
    pub is_image: bool,
}

fn files(event: &Event) -> Vec<RoomFile> {
    let files = event.payload["attachments"].as_array().into_iter().flatten();
    let file = |file: &Value| {
        let name = clean(file["name"].as_str().unwrap_or_default()).unwrap_or_else(|| "file".into());
        Some(RoomFile {
            event: event.id.clone(),
            id: file["attachment_id"].as_str()?.to_owned(),
            name: name.into(),
            size: file["size"].as_u64().unwrap_or(0) as usize,
            is_image: file["kind"] == "image",
        })
    };
    files.filter_map(file).collect()
}

/// What an event says to the user. Most of them are only for Hermes itself.
fn kind(
    event: &Event,
    room: &Room,
    former: &[Member],
    paused: Option<&str>,
    is_continued: impl Fn() -> bool,
) -> Option<Kind> {
    let name = || {
        let id = Some(event.text("member_id")).filter(|id| !id.is_empty());
        let id = id.or(event.actor["id"].as_str()).unwrap_or_default();
        // The member may have left since.
        let member = room.member(id).or_else(|| former.iter().find(|member| *member.id == *id));
        member.map_or_else(|| "An agent".to_owned(), |member| member.called.to_string())
    };
    let notice = |text: &str| Some(Kind::Notice(text.to_owned().into()));
    match event.kind.as_str() {
        "message.user" => {
            let from = (!is_own(event)).then(|| clean(event.actor["display_name"].as_str()?)).flatten();
            Some(Kind::User {
                text: event.text("text").trim().to_owned().into(),
                files: files(event),
                from: from.map(SharedString::from),
            })
        }
        "message.member" => {
            let member = Some(event.text("member_id")).filter(|id| !id.is_empty());
            Some(Kind::Member(Message {
                event: event.id.clone(),
                member: MemberId::new(member.or(event.actor["id"].as_str()).unwrap_or_default()),
                text: event.text("text").trim().to_owned(),
                files: files(event),
                tools: None,
            }))
        }
        "turn.failed" => {
            let error: String = event.text("error").trim().chars().take(MAX_ERROR).collect();
            let error = if error.is_empty() { "Hermes doesn't say why.".into() } else { error };
            Some(Kind::Error(format!("{} couldn't answer. {error}", name()).into()))
        }
        "turn.deferred" => notice(&format!("{} can't be reached, so its answer waits", name())),
        "room.activity" if event.text("status") == "bounded" => {
            if paused == Some(event.text("discussion_event_id")) {
                return None;
            }
            notice(if is_continued() { "Paused at its limit, and continued" } else { "Paused at its limit" })
        }
        "room.stop_requested" => notice("Stopped"),
        "room.renamed" => {
            notice(&clean(event.text("name")).map_or("Renamed".into(), |name| format!("Renamed to “{name}”")))
        }
        "room.members_changed" => notice(&what_changed(&event.payload)),
        "room.disbanded" => notice("This group was ended"),
        "authority.claimed" => notice("Another machine has this group now"),
        _ => None,
    }
}

/// The tools of a turn on one line.
fn tools(payload: &Value) -> Option<SharedString> {
    let mut names: Vec<(String, usize)> = Vec::new();
    let mut failed = 0;
    let tools = payload["tools"].as_array().into_iter().flatten();
    for tool in tools {
        let Some(name) = tool["name"].as_str().and_then(clean) else { continue };
        failed += usize::from(tool["status"] == "error");
        match names.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => names.push((name, 1)),
        }
    }
    let more = names.iter().skip(MAX_TOOLS).map(|(_, count)| count).sum::<usize>();
    let more = more + payload["omitted"].as_u64().unwrap_or(0) as usize;
    let mut parts = names.into_iter().take(MAX_TOOLS).map(|(name, count)| match count {
        1 => name,
        count => format!("{name} ×{count}"),
    });
    let mut line = parts.by_ref().collect::<Vec<_>>().join(", ");
    if line.is_empty() {
        return None;
    }
    if more > 0 {
        line += &format!(", {more} more");
    }
    if failed > 0 {
        line += &format!(" · {failed} failed");
    }
    Some(one_line(&line).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups::rooms::tests::room;
    use serde_json::json;

    fn event(seq: u64, kind: &str, payload: Value) -> Value {
        let actor = match kind {
            "message.user" => json!({"kind": "user", "id": "desktop"}),
            _ => json!({"kind": "gateway", "id": "install:home"}),
        };
        json!({"seq": seq, "event_id": format!("e{seq}"), "kind": kind, "actor": actor, "payload": payload})
    }

    fn page(events: &[Value]) -> Value {
        json!({"events": events})
    }

    fn log(events: Vec<(&str, Value)>) -> Log {
        let events = events.into_iter().zip(1..).map(|((kind, payload), seq)| event(seq, kind, payload));
        let mut log = Log::default();
        log.append(&page(&events.collect::<Vec<_>>())).unwrap();
        log
    }

    fn said(member: &str, text: &str) -> (&'static str, Value) {
        ("message.member", json!({"member_id": member, "text": text, "thread_id": "t"}))
    }

    fn asked(text: &str) -> (&'static str, Value) {
        ("message.user", json!({"text": text, "thread_id": "t"}))
    }

    fn activity(status: &str) -> (&'static str, Value) {
        ("room.activity", json!({"status": status, "thread_id": "t", "discussion_event_id": "e1"}))
    }

    fn continued() -> (&'static str, Value) {
        ("room.continued", json!({"thread_id": "t", "discussion_event_id": "e1"}))
    }

    /// The items in a few letters.
    fn shown(log: &Log, paused: Option<&str>) -> Vec<String> {
        let show = |item: Item| match item.kind {
            Kind::User { text, from, .. } => format!("user{}: {text}", from.unwrap_or_default()),
            Kind::Member(it) => {
                let mark = if item.is_first { "" } else { "+" };
                let tools = it.tools.map(|tools| format!(" [{tools}]")).unwrap_or_default();
                format!("{mark}{}: {}{tools}", it.member, it.text)
            }
            Kind::Notice(text) => format!("- {text}"),
            Kind::Error(text) => format!("! {text}"),
        };
        log.items(&room(), paused).into_iter().map(show).collect()
    }

    #[test]
    fn shows_the_messages_and_little_else() {
        let settled = |message: &str| ("turn.settled", json!({"message_event_id": message}));
        let log = log(vec![
            asked("Which of you has space?"),
            ("turn.started", json!({"member_id": "default"})),
            said("default", "I have 20 GB."),
            settled("e3"),
            (
                "turn.tools",
                json!({"member_id": "default", "message_event_id": "e3",
                "tools": [{"name": "terminal", "status": "ok"}, {"name": "terminal", "status": "error"}]}),
            ),
            said("default", "Or 25."),
            said("hermes-server", "I have 400 GB."),
            settled("e7"),
            ("turn.settled", json!({"passed": true})),
            activity("settled"),
            ("room.routed", json!({})),
            ("room.context_set", json!({})),
        ]);
        let all = [
            "user: Which of you has space?",
            "default: I have 20 GB. [terminal ×2 · 1 failed]",
            "+default: Or 25.",
            "hermes-server: I have 400 GB.",
        ];
        assert_eq!(shown(&log, None), all);
        assert_eq!(log.thread(), Some("t"));
        let message = |text: &str| json!({"text": text, "thread_id": "t"});
        assert!(log.has_message(&message("Which of you has space?"), 0));
        assert!(!log.has_message(&message("Which of you has space?"), 1), "that one was there before");
        assert!(!log.has_message(&message("I have 20 GB."), 0));
    }

    #[test]
    fn says_what_the_user_should_know() {
        let log = log(vec![
            asked("Go"),
            ("turn.deferred", json!({"member_id": "hermes-server", "reason": "member_unavailable"})),
            ("turn.deferred", json!({"member_id": "hermes-server", "reason": "member_unavailable"})),
            ("turn.failed", json!({"member_id": "default", "error": "No credits left."})),
            ("turn.cancelled", json!({"member_id": "default", "reason": "stopped"})),
            ("room.stop_requested", json!({})),
            ("room.renamed", json!({"name": "New\nname"})),
        ]);
        let all = [
            "user: Go",
            "- Hermes · Server can't be reached, so its answer waits",
            "! Hermes · Home couldn't answer. No credits left.",
            "- Stopped",
            "- Renamed to “New name”",
        ];
        assert_eq!(shown(&log, None), all);
    }

    #[test]
    fn keeps_the_name_of_an_agent_that_left() {
        let now = crate::groups::rooms::tests::two_machines()["members"].clone();
        let mut before = now.as_array().unwrap().clone();
        before
            .push(json!({"member_id": "work", "profile": "work", "handle": "work", "display_name": "Wanda"}));
        let log = log(vec![
            said("work", "Done."),
            ("turn.failed", json!({"member_id": "work", "error": "No credits left."})),
            ("room.members_changed", json!({"previous_members": before, "members": now})),
            said("gone", "Who am I?"),
        ]);
        let all =
            ["work: Done.", "! Wanda couldn't answer. No credits left.", "- Wanda left", "gone: Who am I?"];
        assert_eq!(shown(&log, None), all);
        let former = log.former(&room());
        assert_eq!(
            former.iter().map(|it| (&*it.called, &*it.initials)).collect::<Vec<_>>(),
            [("Wanda", "W")]
        );
        assert!(former.iter().all(|it| room().member(&it.id).is_none()));
    }

    #[test]
    fn knows_when_a_discussion_can_go_on() {
        let start = || vec![asked("Go"), said("default", "One"), activity("bounded")];
        let with = |more: Vec<(&'static str, Value)>| log(start().into_iter().chain(more).collect());
        let paused = with(vec![]);
        assert_eq!(paused.pause(5), Some("e1"));
        assert_eq!(paused.pause(0), None, "an older Hermes can't continue");
        assert_eq!(shown(&paused, Some("e1")), ["user: Go", "default: One"], "the card says it");

        assert_eq!(with(vec![continued()]).pause(5), None);
        let again = with(vec![continued(), said("default", "Two"), activity("bounded")]);
        assert_eq!((again.pause(5), again.pause(1)), (Some("e1"), None));
        let lines = [
            "user: Go",
            "default: One",
            "- Paused at its limit, and continued",
            "default: Two",
            "- Paused at its limit",
        ];
        assert_eq!(shown(&again, None), lines);

        assert_eq!(with(vec![asked("Something else")]).pause(5), None);
        assert_eq!(with(vec![("room.stop_requested", json!({}))]).pause(5), None);
        assert_eq!(
            with(vec![("message.user", json!({"text": "x", "thread_id": "other"}))]).pause(5),
            Some("e1")
        );
    }

    #[test]
    fn never_loses_or_doubles_an_event() {
        let events = |range: std::ops::RangeInclusive<u64>| {
            page(
                &range
                    .map(|seq| event(seq, "message.user", json!({"text": seq.to_string()})))
                    .collect::<Vec<_>>(),
            )
        };
        let seqs = |log: &Log| log.events.iter().map(|event| event.seq).collect::<Vec<_>>();
        let mut log = Log::default();
        log.start(1, 4);
        log.append(&events(5..=7)).unwrap();
        // The same page again, as after a lost connection.
        log.append(&events(5..=8)).unwrap();
        assert_eq!((seqs(&log), log.cursor()), (vec![5, 6, 7, 8], 8));
        assert!(log.append(&events(10..=11)).is_err());
        assert_eq!(log.cursor(), 8, "a page with a gap changes nothing");

        assert_eq!(log.before(), 4);
        assert!(log.prepend(&[events(1..=3)]).is_err());
        log.prepend(&[events(2..=3), events(4..=6)]).unwrap();
        assert_eq!((seqs(&log), log.before()), ((2..=8).collect(), 1));
        log.start(2, 0);
        assert!(log.is_empty() && log.cursor() == 0 && log.epoch == 2);
    }

    #[test]
    fn names_who_wrote_for_the_user() {
        let mut routine = event(1, "message.user", json!({"text": "Good morning"}));
        routine["actor"] = json!({"kind": "user", "id": "cron:news", "display_name": "Morning news"});
        let mut log = Log::default();
        log.append(&page(&[routine])).unwrap();
        assert_eq!(shown(&log, None), ["userMorning news: Good morning"]);
        assert_eq!(log.thread(), None, "the user goes on with their own");
    }

    #[test]
    fn tools_fit_on_a_line() {
        let names = ["a", "b", "c", "d", "e", "e"].map(|name| json!({"name": name, "status": "ok"}));
        assert_eq!(tools(&json!({"tools": names, "omitted": 3})).unwrap(), "a, b, c, d, 5 more");
        assert_eq!(tools(&json!({"tools": []})), None);
    }
}
