//! The messages to groups that aren't in their logs yet. They are here and not in a tab, since the user can
//! close that at any time.
//!
//! What the user wrote is always in one place: in the message box, here, or in the log. From the moment that
//! it leaves the box, it is on the disk too, with whether Hermes may have got it.

use super::log::{Item, Kind, Log, PENDING, RoomFile};
use crate::{
    attachment::Attachment,
    groups::rooms::RoomRef,
    ids::{EventId, RoomId},
};
use gpui::SharedString;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Hermes has a message in its log this many seconds after it went out, or never will. Before that, it can
/// still wait for its database there, and the answer to a later question can overtake it.
const SETTLED: f64 = 60.;

/// What is saved of a message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unsent {
    /// Hermes takes a message with the same id only once.
    pub event: EventId,
    pub payload: Value,
    /// The last event that the room had before.
    pub after: u64,
    /// Hermes surely doesn't have it.
    pub is_held: bool,
    /// How many files it has. While it is held, these are only in memory.
    pub files: usize,
    /// When it went out last, in seconds since the Unix epoch.
    #[serde(default)]
    pub sent_at: f64,
    /// The list may not have its room any more.
    #[serde(default)]
    pub room: Option<RoomRef>,
}

pub struct Message {
    pub unsent: Unsent,
    pub files: Vec<Attachment>,
    pub stage: Stage,
    /// Why it isn't there.
    pub why: Option<SharedString>,
    /// An earlier try may have reached Hermes, so that a refusal of a later one proves nothing.
    is_doubtful: bool,
    /// The log was read when Hermes had to have it.
    is_checked: bool,
}

/// What the message to a room was when a question about the room began.
#[derive(Clone, Debug)]
pub struct Mark {
    event: EventId,
    sent_at: f64,
    is_settled: bool,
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
pub struct Outbox(HashMap<RoomId, Message>);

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

    /// The names of the files that are still here, for a line.
    pub fn file_names(&self) -> String {
        self.files.iter().map(|file| &*file.name).collect::<Vec<_>>().join(", ")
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

    /// Whether the user has to decide what becomes of it.
    pub fn is_undecided(&self) -> bool {
        matches!(self.stage, Stage::Unknown | Stage::Unsent)
    }

    /// Whether its words can go back to the user, because it surely didn't arrive.
    pub fn can_be_taken(&self, log: &Log) -> bool {
        match self.stage {
            Stage::Unsent => true,
            Stage::Unknown => self.is_checked && self.is_covered(log),
            _ => false,
        }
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
    pub fn load(saved: BTreeMap<RoomId, Unsent>) -> Self {
        let message = |unsent: Unsent| {
            let is_doubtful = !unsent.is_held;
            let stage = if is_doubtful { Stage::Unknown } else { Stage::Unsent };
            Message { unsent, files: Vec::new(), stage, why: None, is_doubtful, is_checked: false }
        };
        Self(saved.into_iter().map(|(room, unsent)| (room, message(unsent))).collect())
    }

    /// What has to be on the disk.
    pub fn saved(&self) -> BTreeMap<RoomId, Unsent> {
        let messages = self.0.iter().filter(|(_, message)| !matches!(message.stage, Stage::Arrived(_)));
        messages.map(|(room, message)| (room.clone(), message.unsent.clone())).collect()
    }

    pub fn get(&self, room: &RoomId) -> Option<&Message> {
        self.0.get(room)
    }

    /// What ends with the app if the disk has `saved`: the messages whose words aren't there, and those of which only
    /// the files aren't.
    pub fn only_here(&self, saved: &BTreeMap<RoomId, Unsent>) -> (Vec<&Message>, Vec<&Message>) {
        let messages = self.0.iter().filter(|(_, message)| !matches!(message.stage, Stage::Arrived(_)));
        let is_saved =
            |room, message: &Message| saved.get(room).is_some_and(|it| it.event == message.unsent.event);
        let (safe, words): (Vec<_>, Vec<_>) = messages.partition(|(room, message)| is_saved(*room, message));
        let files = safe.into_iter().filter(|(_, it)| it.unsent.is_held && !it.files.is_empty());
        (words.into_iter().map(|it| it.1).collect(), files.map(|it| it.1).collect())
    }

    /// All that can change of a message while it is here, to tell whether something did.
    pub fn state(&self, room: &RoomId) -> Option<impl PartialEq + use<>> {
        let message = self.get(room)?;
        let Message { unsent, stage, why, is_doubtful, is_checked, .. } = message;
        Some((unsent.clone(), *stage, why.clone(), *is_doubtful, *is_checked))
    }

    /// The messages that wait for the user, whatever is open or listed.
    pub fn undecided(&self) -> impl Iterator<Item = &Message> {
        self.0.values().filter(|message| message.is_undecided())
    }

    pub fn is_sending(&self) -> bool {
        self.0.values().any(Message::is_on_its_way)
    }

    /// Takes a new message. There is no space for it while another one is here.
    pub fn start(
        &mut self,
        room: RoomRef,
        event: &EventId,
        payload: Value,
        after: u64,
        files: Vec<Attachment>,
    ) {
        let (id, event) = (room.room.id.clone(), event.clone());
        let unsent = Unsent {
            event,
            payload,
            after,
            is_held: true,
            files: files.len(),
            sent_at: 0.,
            room: Some(room),
        };
        let (stage, why) = (Stage::Waiting, None);
        let message = Message { unsent, files, stage, why, is_doubtful: false, is_checked: false };
        self.0.entry(id).or_insert(message);
    }

    /// The user wants a message to be sent once more, with the same id. Returns the files that Hermes needs
    /// first.
    pub fn again(&mut self, room: &RoomId) -> Option<Vec<Attachment>> {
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
    pub fn go(&mut self, room: &RoomId, event: &EventId, files: Vec<Value>, now: f64) -> Option<Value> {
        let message = self.0.get_mut(room).filter(|message| message.unsent.event == *event)?;
        if !files.is_empty() {
            message.unsent.payload["attachments"] = files.into();
        }
        (message.stage, message.unsent.is_held) = (Stage::Going, false);
        (message.unsent.sent_at, message.is_checked) = (now, false);
        Some(message.unsent.payload.clone())
    }

    /// Takes over what came of a try. The answer can be late, and then says nothing about the message that is
    /// here now.
    pub fn answer(&mut self, room: &RoomId, event: &EventId, answer: Answer) {
        let Some(message) = self.0.get_mut(room).filter(|message| message.unsent.event == *event) else {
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

    /// Remembers what a question that begins now can say about a message.
    pub fn mark(&self, room: &RoomId, now: f64) -> Option<Mark> {
        let message = self.get(room).filter(|it| matches!(it.stage, Stage::Arrived(_) | Stage::Unknown))?;
        let sent_at = message.unsent.sent_at;
        Some(Mark { event: message.unsent.event.clone(), sent_at, is_settled: now - sent_at >= SETTLED })
    }

    /// Hermes had this last event when it was asked.
    pub fn check(&mut self, room: &RoomId, mark: &Mark, latest: u64) {
        let is_same =
            |it: &&mut Message| (&it.unsent.event, it.unsent.sent_at) == (&mark.event, mark.sent_at);
        let Some(message) = self.0.get_mut(room).filter(is_same) else { return };
        match message.stage {
            // It took the message and lost it since.
            Stage::Arrived(seq) if seq > latest => {
                (message.stage, message.is_doubtful) = (Stage::Unknown, true);
            }
            Stage::Unknown => message.is_checked |= mark.is_settled,
            _ => {}
        }
    }

    pub fn is_in(&self, room: &RoomId, log: &Log) -> bool {
        self.get(room).is_some_and(|message| message.is_in(log))
    }

    /// Gives a message away: to the log, which has it now, or back to the user.
    pub fn take(&mut self, room: &RoomId) -> Option<Message> {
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

    fn at(id: &str) -> RoomRef {
        let room = json!({"machine": "m", "profile": "p", "id": id});
        serde_json::from_value(json!({"room": room, "title": "A group"})).unwrap()
    }

    fn outbox(event: &str, text: &str, after: u64) -> Outbox {
        let mut outbox = Outbox::default();
        outbox.start(at(ROOM), &event.into(), payload(text), after, Vec::new());
        outbox
    }

    fn stage(outbox: &Outbox) -> Option<Stage> {
        outbox.get(&ROOM.into()).map(|message| message.stage)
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
        outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
        assert_eq!(stage(&restart(&outbox)), Some(Stage::Unknown));
        outbox.answer(&ROOM.into(), &"a".into(), Answer::Unknown);
        assert_eq!(stage(&restart(&outbox)), Some(Stage::Unknown));
        outbox.answer(&ROOM.into(), &"a".into(), Answer::Arrived(Some(6)));
        assert_eq!(stage(&restart(&outbox)), None, "Hermes has it, so the log shows it");
    }

    #[test]
    fn a_refused_message_stays_until_somebody_takes_it() {
        let mut outbox = outbox("a", "Hi", 5);
        outbox.go(&ROOM.into(), &"a".into(), vec![json!({"attachment_id": "f"})], 1000.);
        outbox.answer(&ROOM.into(), &"a".into(), Answer::Refused("No.".into()));
        // Nobody may look at the room, and the app can end.
        assert_eq!((stage(&outbox), stage(&restart(&outbox))), (Some(Stage::Unsent), Some(Stage::Unsent)));
        assert!(!outbox.is_in(&ROOM.into(), &log(5, &["Hi"])), "another app wrote the same");
        assert!(outbox.get(&ROOM.into()).unwrap().unsent.payload["attachments"].is_null());
        // It can go out again, as the same message.
        assert!(outbox.again(&ROOM.into()).is_some());
        assert_eq!(
            (stage(&outbox), outbox.go(&ROOM.into(), &"a".into(), vec![], 1000.)),
            (Some(Stage::Waiting), Some(payload("Hi")))
        );
    }

    #[test]
    fn a_late_answer_leaves_the_next_message_alone() {
        for late in [Answer::Arrived(Some(6)), Answer::Unknown, Answer::Refused("No.".into())] {
            let mut outbox = outbox("a", "Yes", 5);
            outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
            // The log has it before the answer comes, and the user writes the same once more.
            assert!(outbox.is_in(&ROOM.into(), &log(5, &["Yes"])));
            outbox.take(&ROOM.into());
            outbox.start(at(ROOM), &"b".into(), payload("Yes"), 6, Vec::new());
            outbox.answer(&ROOM.into(), &"a".into(), late);
            assert_eq!(stage(&outbox), Some(Stage::Waiting));
            assert!(
                outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.).is_none(),
                "only the new one can go out"
            );
            outbox.go(&ROOM.into(), &"b".into(), Vec::new(), 1000.);
            assert!(!outbox.is_in(&ROOM.into(), &log(5, &["Yes"])), "that is the first one");
            assert_eq!(outbox.saved()[ROOM].event, "b".into(), "nobody would learn that it was lost");
            assert!(outbox.is_in(&ROOM.into(), &log(5, &["Yes", "Yes"])));
        }
    }

    #[test]
    fn finds_a_message_that_is_older_than_the_log_here() {
        let mut outbox = outbox("a", "Hi", 5);
        outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
        outbox.answer(&ROOM.into(), &"a".into(), Answer::Unknown);
        let late = log(300, &["Something else"]);
        assert!(!outbox.is_in(&ROOM.into(), &late) && !outbox.get(&ROOM.into()).unwrap().is_covered(&late));
        // Hermes has it already, and says where.
        outbox.again(&ROOM.into());
        outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
        outbox.answer(&ROOM.into(), &"a".into(), Answer::Arrived(Some(6)));
        assert!(outbox.is_in(&ROOM.into(), &late), "the message box is blocked");
    }

    #[test]
    fn a_refusal_of_a_second_try_proves_nothing() {
        for is_restarted in [false, true] {
            let mut outbox = outbox("a", "Hi", 5);
            outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
            outbox.answer(&ROOM.into(), &"a".into(), Answer::Unknown);
            if is_restarted {
                outbox = restart(&outbox);
            }
            outbox.again(&ROOM.into());
            // The first one may be there, so this doesn't say that it isn't.
            assert_eq!(stage(&restart(&outbox)), Some(Stage::Unknown));
            outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
            outbox.answer(&ROOM.into(), &"a".into(), Answer::Refused("No.".into()));
            assert_eq!(stage(&outbox), Some(Stage::Unknown));
        }
    }

    #[test]
    fn a_message_that_hermes_lost_again_is_not_forgotten() {
        let mut outbox = outbox("a", "Hi", 5);
        outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
        outbox.answer(&ROOM.into(), &"a".into(), Answer::Arrived(Some(6)));
        let mark = outbox.mark(&ROOM.into(), 1000.).unwrap();
        outbox.check(&ROOM.into(), &mark, 6);
        assert_eq!(stage(&outbox), Some(Stage::Arrived(6)));
        // The database of Hermes was restored from an old copy.
        outbox.check(&ROOM.into(), &mark, 3);
        assert_eq!((stage(&outbox), outbox.saved().len()), (Some(Stage::Unknown), 1));
    }

    #[test]
    fn a_question_that_says_nothing_new_changes_nothing() {
        let mut outbox = outbox("a", "Hi", 5);
        outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
        outbox.answer(&ROOM.into(), &"a".into(), Answer::Unknown);
        // Hermes is asked again and again while the room is in view.
        let mut ask = |now| {
            let (before, mark) = (outbox.state(&ROOM.into()), outbox.mark(&ROOM.into(), now).unwrap());
            outbox.check(&ROOM.into(), &mark, 5);
            outbox.state(&ROOM.into()) != before
        };
        assert!(!ask(1002.));
        assert!(ask(1000. + SETTLED), "it can be dismissed from now on");
        assert!(!ask(1002. + SETTLED));
        let before = outbox.state(&ROOM.into());
        outbox.take(&ROOM.into());
        assert!(outbox.state(&ROOM.into()) != before);
    }

    #[test]
    fn there_is_one_message_for_each_room() {
        let mut outbox = outbox("a", "Hi", 5);
        // Another connection leads to the same room.
        outbox.start(at(ROOM), &"b".into(), payload("Hi"), 5, Vec::new());
        assert_eq!(outbox.get(&ROOM.into()).unwrap().unsent.event, "a".into());
        assert!(outbox.again(&ROOM.into()).is_none(), "it is on its way already");
        outbox.start(at("room-2"), &"c".into(), payload("Ho"), 0, Vec::new());
        assert_eq!(outbox.saved().len(), 2);
    }

    #[test]
    fn files_are_lost_with_the_app() {
        let file = Attachment::new("a.txt".into(), vec![1], None).unwrap();
        let mut outbox = Outbox::default();
        outbox.start(at(ROOM), &"a".into(), payload(""), 5, vec![file]);
        assert_eq!(outbox.get(&ROOM.into()).unwrap().file_names(), "a.txt");
        let mut again = restart(&outbox);
        assert!(!again.get(&ROOM.into()).unwrap().is_whole() && again.again(&ROOM.into()).is_none());
        // Once Hermes has them, the message only names them.
        outbox.go(&ROOM.into(), &"a".into(), vec![json!({"attachment_id": "f"})], 1000.);
        let mut again = restart(&outbox);
        assert_eq!(again.again(&ROOM.into()).map(|files| files.len()), Some(0));
        assert!(!again.is_in(&ROOM.into(), &log(5, &[""])), "a message with other files");
    }

    #[test]
    fn knows_what_only_the_app_has() {
        let count = |outbox: &Outbox, saved: &BTreeMap<_, _>| {
            let (words, files) = outbox.only_here(saved);
            (words.len(), files.len())
        };
        let mut outbox = outbox("a", "Hi", 5);
        let saved = outbox.saved();
        assert_eq!((count(&outbox, &BTreeMap::new()), count(&outbox, &saved)), ((1, 0), (0, 0)));
        // The disk still has the message before this one.
        outbox.take(&ROOM.into());
        let file = Attachment::new("a.txt".into(), vec![1], None).unwrap();
        outbox.start(at(ROOM), &"b".into(), payload("Ho"), 6, vec![file]);
        assert_eq!((count(&outbox, &saved), count(&outbox, &outbox.saved())), ((1, 0), (0, 1)));
        // After a restart there is nothing left to lose.
        assert_eq!(count(&restart(&outbox), &outbox.saved()), (0, 0));
        // Once Hermes has the files, or all of it, they aren't only here.
        outbox.go(&ROOM.into(), &"b".into(), vec![json!({"attachment_id": "f"})], 1000.);
        assert_eq!(count(&outbox, &outbox.saved()), (0, 0));
        outbox.answer(&ROOM.into(), &"b".into(), Answer::Arrived(Some(7)));
        assert_eq!(count(&outbox, &BTreeMap::new()), (0, 0));
    }

    /// Goes through all orders of what can happen, and looks where the words are after each step.
    #[test]
    fn words_are_always_in_one_place() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Step {
            Send,
            /// Hermes stores a message, also one whose answer nobody waits for any more.
            Store,
            AnswerIsRight,
            AnswerIsLost,
            Refuse,
            /// Hermes answers a question at once, and this can overtake a message.
            AskForLog,
            ReadLog,
            /// What Hermes didn't store until then, it never will.
            Wait,
            Restart,
            Again,
            /// The user can do that whenever the app allows it.
            TakeBack,
        }
        use Step::*;
        const ALL: [Step; 11] = [
            Send,
            Store,
            AnswerIsRight,
            AnswerIsLost,
            Refuse,
            AskForLog,
            ReadLog,
            Wait,
            Restart,
            Again,
            TakeBack,
        ];

        /// Returns whether all of these can happen in this order.
        fn run(steps: &[Step]) -> bool {
            let (mut boxed, mut outbox, mut is_stored) = (true, Outbox::default(), false);
            // Hermes still has it in its hands.
            let mut is_pending = false;
            let mut is_calling = false;
            let mut now = 1000.;
            // It was read before the message was written.
            let mut here = log(5, &[]);
            let mut asked = None;
            for (index, step) in steps.iter().enumerate() {
                match step {
                    Send if boxed && !is_stored => {
                        outbox.start(at(ROOM), &"a".into(), payload("Hi"), 5, Vec::new());
                        outbox.go(&ROOM.into(), &"a".into(), Vec::new(), now);
                        (boxed, is_calling, is_pending) = (false, true, true);
                    }
                    Store if is_pending => (is_stored, is_pending) = (true, false),
                    AnswerIsRight if is_calling && is_stored => {
                        outbox.answer(&ROOM.into(), &"a".into(), Answer::Arrived(Some(6)));
                        is_calling = false;
                    }
                    AnswerIsLost if is_calling => {
                        outbox.answer(&ROOM.into(), &"a".into(), Answer::Unknown);
                        is_calling = false;
                    }
                    Refuse if is_calling => {
                        // A second try can be refused although the first one arrived, or still will.
                        let is_first = outbox.get(&ROOM.into()).is_some_and(|it| !it.is_doubtful);
                        if is_first && is_stored {
                            return false;
                        }
                        is_pending &= !is_first;
                        outbox.answer(&ROOM.into(), &"a".into(), Answer::Refused("No.".into()));
                        is_calling = false;
                    }
                    AskForLog if asked.is_none() => asked = Some((outbox.mark(&ROOM.into(), now), is_stored)),
                    ReadLog if asked.is_some() => {
                        let Some((mark, had)) = asked.take() else { return false };
                        here = log(5, if had { &["Hi"] } else { &[] });
                        if let Some(mark) = mark {
                            outbox.check(&ROOM.into(), &mark, here.cursor());
                        }
                        if outbox.is_in(&ROOM.into(), &here) {
                            outbox.take(&ROOM.into());
                        }
                    }
                    Wait if is_pending || steps[index - 1] != Wait => {
                        (now, is_pending) = (now + SETTLED, false)
                    }
                    Restart if steps[index - 1] != Restart => {
                        outbox = restart(&outbox);
                        (is_calling, asked) = (false, None);
                    }
                    Again if !is_calling && outbox.again(&ROOM.into()).is_some() => {
                        is_calling = outbox.go(&ROOM.into(), &"a".into(), Vec::new(), now).is_some();
                        is_pending = !is_stored;
                    }
                    TakeBack if outbox.get(&ROOM.into()).is_some_and(|it| it.can_be_taken(&here)) => {
                        boxed = outbox.take(&ROOM.into()).is_some();
                    }
                    _ => return false,
                }
                let is_here = outbox.get(&ROOM.into()).is_some();
                // What Hermes surely has is shown when the log is read, and nothing else is needed for that.
                let is_there = is_stored && !is_here;
                let places = [boxed, is_here, is_there].iter().filter(|it| **it).count();
                assert_eq!(places, 1, "{:?}", &steps[..=index]);
                if let Some(Stage::Unsent) = stage(&outbox) {
                    assert!(!is_stored && !is_pending, "{:?}", &steps[..=index]);
                }
            }
            true
        }
        fn go_on(steps: &mut Vec<Step>) {
            if run(steps) && steps.len() < 7 {
                for step in ALL {
                    steps.push(step);
                    go_on(steps);
                    steps.pop();
                }
            }
        }
        go_on(&mut vec![Send]);
        // The user gets the words back in the end.
        assert!(run(&[Send, AnswerIsLost, Wait, AskForLog, ReadLog, TakeBack]));
        assert!(run(&[Send, Refuse, TakeBack]) && !run(&[Send, AnswerIsLost, Wait, TakeBack]));
    }

    #[test]
    fn a_message_waits_for_the_user_wherever_it_is() {
        for answer in [Answer::Unknown, Answer::Refused("No.".into())] {
            let mut outbox = outbox("a", "Hi", 5);
            assert_eq!(outbox.undecided().count(), 0, "it is on its way");
            outbox.go(&ROOM.into(), &"a".into(), Vec::new(), 1000.);
            outbox.answer(&ROOM.into(), &"a".into(), answer);
            // Its room can be missing in the list then, and no tab may be open.
            for outbox in [&outbox, &restart(&outbox)] {
                let rooms: Vec<_> = outbox.undecided().map(|it| it.unsent.room.clone()).collect();
                assert_eq!(rooms, [Some(at(ROOM))]);
            }
        }
    }
}
