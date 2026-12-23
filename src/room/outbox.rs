//! The messages to groups that aren't in their logs yet. They are here and not in a tab, since the user can
//! close that at any time.
//!
//! What the user wrote is always in one place: in the message box, here, or in the log. From the moment that
//! it leaves the box, it is on the disk too, with whether Hermes may have got it.

use super::log::{Item, Kind, Log, PENDING, RoomFile};
use crate::attachment::Attachment;
use gpui::SharedString;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// What is saved of a message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unsent {
    /// Hermes takes a message with the same id only once.
    pub event: String,
    pub payload: Value,
    /// The last event that the room had before.
    pub after: u64,
    /// Hermes surely doesn't have it.
    pub is_held: bool,
    /// How many files it has. While it is held, these are only in memory.
    pub files: usize,
}

pub struct Message {
    pub unsent: Unsent,
    pub files: Vec<Attachment>,
    pub stage: Stage,
    /// Why it isn't there.
    pub why: Option<SharedString>,
    /// An earlier try may have reached Hermes, so that a refusal of a later one proves nothing.
    is_doubtful: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    /// It goes out soon.
    Waiting,
    Going,
    /// Hermes has it as this event, and the log will have it soon.
    Arrived(u64),
    /// Nobody knows whether it arrived.
    Unknown,
    /// Hermes doesn't have it, and the user decides what comes next.
    Unsent,
}

/// What came of a try to send a message.
pub enum Answer {
    /// The number of its event.
    Arrived(Option<u64>),
    Refused(SharedString),
    Unknown,
}

/// There is at most one message for each room, however many connections lead to it.
#[derive(Default)]
pub struct Outbox(HashMap<String, Message>);

impl Message {
    pub fn text(&self) -> &str {
        self.unsent.payload["text"].as_str().unwrap_or_default()
    }

    pub fn is_on_its_way(&self) -> bool {
        matches!(self.stage, Stage::Waiting | Stage::Going)
    }

    /// Whether all of it is still there. Files are lost with the app.
    pub fn is_whole(&self) -> bool {
        !self.unsent.is_held || self.files.len() == self.unsent.files
    }

    fn is_in(&self, log: &Log) -> bool {
        match self.stage {
            Stage::Waiting | Stage::Unsent => false,
            // It can be older than all that was read of the log.
            Stage::Arrived(seq) => log.cursor() >= seq,
            Stage::Going | Stage::Unknown => log.has_message(&self.unsent.payload, self.unsent.after),
        }
    }

    /// Whether the log that was read would have it, if it had arrived.
    pub fn is_covered(&self, log: &Log) -> bool {
        log.before() <= self.unsent.after
    }

    /// How it is shown until the log has it. If it may be lost, a card has it instead.
    pub fn item(&self) -> Option<Item> {
        let file = |file: &Attachment| RoomFile {
            event: self.unsent.event.clone(),
            id: file.key.clone(),
            name: file.name.clone().into(),
            size: file.bytes.len(),
            // It is shown once Hermes has it.
            is_image: false,
        };
        let files = self.files.iter().map(file).collect();
        let kind = Kind::User { text: self.text().to_owned().into(), files, from: None };
        let is_shown = !matches!(self.stage, Stage::Unknown | Stage::Unsent);
        is_shown.then_some(Item { key: PENDING, is_first: true, kind })
    }
}

impl Outbox {
    /// Takes over what the app had begun when it ended.
    pub fn load(saved: BTreeMap<String, Unsent>) -> Self {
        let message = |unsent: Unsent| {
            let is_doubtful = !unsent.is_held;
            let stage = if is_doubtful { Stage::Unknown } else { Stage::Unsent };
            Message { unsent, files: Vec::new(), stage, why: None, is_doubtful }
        };
        Self(saved.into_iter().map(|(room, unsent)| (room, message(unsent))).collect())
    }

    /// What has to be on the disk.
    pub fn saved(&self) -> BTreeMap<String, Unsent> {
        let messages = self.0.iter().filter(|(_, message)| !matches!(message.stage, Stage::Arrived(_)));
        messages.map(|(room, message)| (room.clone(), message.unsent.clone())).collect()
    }

    pub fn get(&self, room: &str) -> Option<&Message> {
        self.0.get(room)
    }

    /// Takes a new message. There is no space for it while another one is here.
    pub fn start(&mut self, room: &str, event: &str, payload: Value, after: u64, files: Vec<Attachment>) {
        let event = event.to_owned();
        let unsent = Unsent { event, payload, after, is_held: true, files: files.len() };
        let message = Message { unsent, files, stage: Stage::Waiting, why: None, is_doubtful: false };
        self.0.entry(room.to_owned()).or_insert(message);
    }

    /// The user wants a message to be sent once more, with the same id. Returns the files that Hermes needs
    /// first.
    pub fn again(&mut self, room: &str) -> Option<Vec<Attachment>> {
        let message = self.0.get_mut(room).filter(|message| message.is_whole())?;
        message.stage = match message.stage {
            Stage::Unknown => Stage::Going,
            Stage::Unsent => Stage::Waiting,
            _ => return None,
        };
        message.why = None;
        Some(if message.unsent.is_held { message.files.clone() } else { Vec::new() })
    }

    /// From now on, Hermes may have the message. Returns what to send.
    pub fn go(&mut self, room: &str, event: &str, files: Vec<Value>) -> Option<Value> {
        let message = self.0.get_mut(room).filter(|message| message.unsent.event == event)?;
        if !files.is_empty() {
            message.unsent.payload["attachments"] = files.into();
        }
        (message.stage, message.unsent.is_held) = (Stage::Going, false);
        Some(message.unsent.payload.clone())
    }

    /// Takes over what came of a try. The answer can be late, and then says nothing about the message that is
    /// here now.
    pub fn answer(&mut self, room: &str, event: &str, answer: Answer) {
        let Some(message) = self.0.get_mut(room).filter(|message| message.unsent.event == event) else {
            return;
        };
        match answer {
            // Without a number, it is the next event at least.
            Answer::Arrived(seq) => message.stage = Stage::Arrived(seq.unwrap_or(message.unsent.after + 1)),
            Answer::Refused(why) if message.is_doubtful => {
                (message.stage, message.why) = (Stage::Unknown, Some(why));
            }
            Answer::Refused(why) => {
                (message.stage, message.why) = (Stage::Unsent, Some(why));
                message.unsent.is_held = true;
                // Hermes gets its files again with the next try.
                message.unsent.payload.as_object_mut().map(|payload| payload.remove("attachments"));
            }
            Answer::Unknown => (message.stage, message.is_doubtful) = (Stage::Unknown, true),
        }
    }

    /// Hermes had this last event after it took the message, so it may have lost it since.
    pub fn check(&mut self, room: &str, event: &str, latest: u64) {
        let message = self.0.get_mut(room).filter(|message| message.unsent.event == event);
        if let Some(message) = message
            && matches!(message.stage, Stage::Arrived(seq) if seq > latest)
        {
            (message.stage, message.is_doubtful) = (Stage::Unknown, true);
        }
    }

    pub fn is_in(&self, room: &str, log: &Log) -> bool {
        self.get(room).is_some_and(|message| message.is_in(log))
    }

    /// Gives a message away: to the log, which has it now, or back to the user.
    pub fn take(&mut self, room: &str) -> Option<Message> {
        self.0.remove(room)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROOM: &str = "room-1";

    fn payload(text: &str) -> Value {
        json!({"text": text, "thread_id": "t"})
    }

    fn outbox(event: &str, text: &str, after: u64) -> Outbox {
        let mut outbox = Outbox::default();
        outbox.start(ROOM, event, payload(text), after, Vec::new());
        outbox
    }

    fn stage(outbox: &Outbox) -> Option<Stage> {
        outbox.get(ROOM).map(|message| message.stage)
    }

    /// A log that was read after `start`, with these messages of the user.
    fn log(start: u64, texts: &[&str]) -> Log {
        let events = texts.iter().zip(start + 1..).map(|(text, seq)| {
            json!({"seq": seq, "event_id": format!("user:{seq}"), "kind": "message.user",
                "actor": {"kind": "user", "id": "desktop"}, "payload": payload(text)})
        });
        let mut log = Log::default();
        log.start(1, start);
        log.append(&json!({"events": events.collect::<Vec<_>>()})).unwrap();
        log
    }

    /// The app ends, and starts again.
    fn restart(outbox: &Outbox) -> Outbox {
        let saved = serde_json::to_string(&outbox.saved()).unwrap();
        Outbox::load(serde_json::from_str(&saved).unwrap())
    }

    #[test]
    fn the_app_can_end_at_each_step() {
        let mut outbox = outbox("a", "Hi", 5);
        // It waits for a permission, or for its files.
        assert_eq!(stage(&restart(&outbox)), Some(Stage::Unsent), "the words are lost");
        outbox.go(ROOM, "a", Vec::new());
        assert_eq!(stage(&restart(&outbox)), Some(Stage::Unknown));
        outbox.answer(ROOM, "a", Answer::Unknown);
        assert_eq!(stage(&restart(&outbox)), Some(Stage::Unknown));
        outbox.answer(ROOM, "a", Answer::Arrived(Some(6)));
        assert_eq!(stage(&restart(&outbox)), None, "Hermes has it, so the log shows it");
    }

    #[test]
    fn a_refused_message_stays_until_somebody_takes_it() {
        let mut outbox = outbox("a", "Hi", 5);
        outbox.go(ROOM, "a", vec![json!({"attachment_id": "f"})]);
        outbox.answer(ROOM, "a", Answer::Refused("No.".into()));
        // Nobody may look at the room, and the app can end.
        assert_eq!((stage(&outbox), stage(&restart(&outbox))), (Some(Stage::Unsent), Some(Stage::Unsent)));
        assert!(!outbox.is_in(ROOM, &log(5, &["Hi"])), "another app wrote the same");
        assert!(outbox.get(ROOM).unwrap().unsent.payload["attachments"].is_null());
        // It can go out again, as the same message.
        assert!(outbox.again(ROOM).is_some());
        assert_eq!(
            (stage(&outbox), outbox.go(ROOM, "a", vec![])),
            (Some(Stage::Waiting), Some(payload("Hi")))
        );
    }

    #[test]
    fn a_late_answer_leaves_the_next_message_alone() {
        for late in [Answer::Arrived(Some(6)), Answer::Unknown, Answer::Refused("No.".into())] {
            let mut outbox = outbox("a", "Yes", 5);
            outbox.go(ROOM, "a", Vec::new());
            // The log has it before the answer comes, and the user writes the same once more.
            assert!(outbox.is_in(ROOM, &log(5, &["Yes"])));
            outbox.take(ROOM);
            outbox.start(ROOM, "b", payload("Yes"), 6, Vec::new());
            outbox.answer(ROOM, "a", late);
            assert_eq!(stage(&outbox), Some(Stage::Waiting));
            assert!(outbox.go(ROOM, "a", Vec::new()).is_none(), "only the new one can go out");
            outbox.go(ROOM, "b", Vec::new());
            assert!(!outbox.is_in(ROOM, &log(5, &["Yes"])), "that is the first one");
            assert_eq!(outbox.saved()[ROOM].event, "b", "nobody would learn that it was lost");
            assert!(outbox.is_in(ROOM, &log(5, &["Yes", "Yes"])));
        }
    }

    #[test]
    fn finds_a_message_that_is_older_than_the_log_here() {
        let mut outbox = outbox("a", "Hi", 5);
        outbox.go(ROOM, "a", Vec::new());
        outbox.answer(ROOM, "a", Answer::Unknown);
        let late = log(300, &["Something else"]);
        assert!(!outbox.is_in(ROOM, &late) && !outbox.get(ROOM).unwrap().is_covered(&late));
        // Hermes has it already, and says where.
        outbox.again(ROOM);
        outbox.go(ROOM, "a", Vec::new());
        outbox.answer(ROOM, "a", Answer::Arrived(Some(6)));
        assert!(outbox.is_in(ROOM, &late), "the message box is blocked");
    }

    #[test]
    fn a_refusal_of_a_second_try_proves_nothing() {
        for is_restarted in [false, true] {
            let mut outbox = outbox("a", "Hi", 5);
            outbox.go(ROOM, "a", Vec::new());
            outbox.answer(ROOM, "a", Answer::Unknown);
            if is_restarted {
                outbox = restart(&outbox);
            }
            outbox.again(ROOM);
            // The first one may be there, so this doesn't say that it isn't.
            assert_eq!(stage(&restart(&outbox)), Some(Stage::Unknown));
            outbox.go(ROOM, "a", Vec::new());
            outbox.answer(ROOM, "a", Answer::Refused("No.".into()));
            assert_eq!(stage(&outbox), Some(Stage::Unknown));
        }
    }

    #[test]
    fn a_message_that_hermes_lost_again_is_not_forgotten() {
        let mut outbox = outbox("a", "Hi", 5);
        outbox.go(ROOM, "a", Vec::new());
        outbox.answer(ROOM, "a", Answer::Arrived(Some(6)));
        outbox.check(ROOM, "a", 6);
        assert_eq!(stage(&outbox), Some(Stage::Arrived(6)));
        // The database of Hermes was restored from an old copy.
        outbox.check(ROOM, "a", 3);
        assert_eq!((stage(&outbox), outbox.saved().len()), (Some(Stage::Unknown), 1));
    }

    #[test]
    fn there_is_one_message_for_each_room() {
        let mut outbox = outbox("a", "Hi", 5);
        // Another connection leads to the same room.
        outbox.start(ROOM, "b", payload("Hi"), 5, Vec::new());
        assert_eq!(outbox.get(ROOM).unwrap().unsent.event, "a");
        assert!(outbox.again(ROOM).is_none(), "it is on its way already");
        outbox.start("room-2", "c", payload("Ho"), 0, Vec::new());
        assert_eq!(outbox.saved().len(), 2);
    }

    #[test]
    fn files_are_lost_with_the_app() {
        let file = Attachment::new("a.txt".into(), vec![1], None).unwrap();
        let mut outbox = Outbox::default();
        outbox.start(ROOM, "a", payload(""), 5, vec![file]);
        let mut again = restart(&outbox);
        assert!(!again.get(ROOM).unwrap().is_whole() && again.again(ROOM).is_none());
        // Once Hermes has them, the message only names them.
        outbox.go(ROOM, "a", vec![json!({"attachment_id": "f"})]);
        let mut again = restart(&outbox);
        assert_eq!(again.again(ROOM).map(|files| files.len()), Some(0));
        assert!(!again.is_in(ROOM, &log(5, &[""])), "a message with other files");
    }

    /// Goes through all orders of what can happen, and looks where the words are after each step.
    #[test]
    fn words_are_always_in_one_place() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Step {
            Send,
            /// Hermes stores what is on its way.
            Store,
            AnswerIsRight,
            AnswerIsLost,
            Refuse,
            ReadLog,
            Restart,
            Again,
            TakeBack,
        }
        use Step::*;
        const ALL: [Step; 9] =
            [Send, Store, AnswerIsRight, AnswerIsLost, Refuse, ReadLog, Restart, Again, TakeBack];

        fn run(steps: &[Step]) {
            let (mut boxed, mut outbox, mut is_stored) = (true, Outbox::default(), false);
            let (mut is_calling, mut is_read) = (false, false);
            for (index, step) in steps.iter().enumerate() {
                match step {
                    Send if boxed && !is_stored => {
                        outbox.start(ROOM, "a", payload("Hi"), 5, Vec::new());
                        outbox.go(ROOM, "a", Vec::new());
                        (boxed, is_calling) = (false, true);
                    }
                    Store if is_calling => is_stored = true,
                    AnswerIsRight if is_calling && is_stored => {
                        outbox.answer(ROOM, "a", Answer::Arrived(Some(6)));
                        is_calling = false;
                    }
                    AnswerIsLost if is_calling => {
                        outbox.answer(ROOM, "a", Answer::Unknown);
                        is_calling = false;
                    }
                    // A second try can be refused although the first one arrived.
                    Refuse
                        if is_calling
                            && (!is_stored || outbox.get(ROOM).is_some_and(|it| it.is_doubtful)) =>
                    {
                        outbox.answer(ROOM, "a", Answer::Refused("No.".into()));
                        is_calling = false;
                    }
                    ReadLog => {
                        is_read = true;
                        if outbox.is_in(ROOM, &log(5, if is_stored { &["Hi"] } else { &[] })) {
                            outbox.take(ROOM);
                        }
                    }
                    Restart => {
                        outbox = restart(&outbox);
                        (is_calling, is_read) = (false, false);
                    }
                    Again if !is_calling && outbox.again(ROOM).is_some() => {
                        is_calling = outbox.go(ROOM, "a", Vec::new()).is_some();
                    }
                    // The app allows it once it read the log.
                    TakeBack if !is_calling && is_read && steps[index - 1] == ReadLog => {
                        if matches!(stage(&outbox), Some(Stage::Unknown | Stage::Unsent)) {
                            boxed = outbox.take(ROOM).is_some();
                        }
                    }
                    _ => return,
                }
                let is_here = outbox.get(ROOM).is_some();
                // What Hermes surely has is shown when the log is read, and nothing else is needed for that.
                let is_there = is_stored && !is_here;
                let places = [boxed, is_here, is_there].iter().filter(|it| **it).count();
                assert_eq!(places, 1, "{:?}", &steps[..=index]);
                if let Some(Stage::Unsent) = stage(&outbox) {
                    assert!(!is_stored, "{:?}", &steps[..=index]);
                }
            }
        }
        fn go_on(steps: &mut Vec<Step>) {
            run(steps);
            if steps.len() < 6 {
                for step in ALL {
                    steps.push(step);
                    go_on(steps);
                    steps.pop();
                }
            }
        }
        go_on(&mut vec![Send]);
    }
}
