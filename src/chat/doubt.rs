//! Notices that the chat still says that Hermes works, or is still being read, although that is over.

use super::{ChatView, Loading};
use crate::{
    ids::ChatId,
    transcript::{Event, Phase, Transcript},
};
use gpui::Context;
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

/// How long Hermes has to say that nothing runs before the chat is read again, and how often. A turn that ends or
/// starts can be known here a moment before or after that.
const LONGEST_DOUBT: Duration = Duration::from_secs(30);
const LEAST_ANSWERS: usize = 3;

/// Longer than all requests together can take that read a chat.
const LONGEST_READ: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(super) struct Doubt {
    /// Since when Hermes says that nothing runs while the chat says that it works, and how often it did.
    idle: Option<(Instant, usize)>,
    /// The chat was read for that already. If Hermes says two things about the same turn, once is enough.
    has_read: bool,
    /// Since when the chat is being read.
    busy: Option<Instant>,
    /// The chat is being read because of a doubt, so a user who reads further up keeps the place.
    pub keeps_place: bool,
}

impl Doubt {
    /// Follows an event of the chat. Each turn can be missed on its own.
    pub fn heard(&mut self, event: &Event) {
        if event.kind == "message.start" {
            (self.idle, self.has_read) = (None, false);
        }
    }

    /// Takes one answer of Hermes, and returns whether the chat has to be read.
    fn is_wrong(&mut self, works: bool, is_idle: bool, now: Instant) -> bool {
        if !works {
            self.has_read = false;
        }
        if !works || !is_idle {
            self.idle = None;
            return false;
        }
        let (since, answers) = self.idle.get_or_insert((now, 0));
        *answers += 1;
        let is_sure = *answers >= LEAST_ANSWERS && now.duration_since(*since) >= LONGEST_DOUBT;
        is_sure && !std::mem::replace(&mut self.has_read, true)
    }

    /// Whether the chat is being read for longer than that can take.
    fn is_stuck(&mut self, is_busy: bool, now: Instant) -> bool {
        if !is_busy {
            self.busy = None;
            return false;
        }
        let is_stuck = now.duration_since(*self.busy.get_or_insert(now)) >= LONGEST_READ;
        if is_stuck {
            self.busy = None;
        }
        is_stuck
    }
}

/// Whether the chat says that Hermes works, or has messages that wait for it. A question and a lost turn wait for the
/// user, and Hermes says that a chat with one of them isn't idle.
fn works(chat: &Transcript) -> bool {
    let is_working = chat.phase != Phase::Idle || !chat.queued.is_empty();
    is_working && chat.lost.is_none() && chat.prompts.is_empty()
}

impl ChatView {
    /// Compares the chat with what Hermes says about those of its profile: `resting` has the ones in which nothing runs
    /// or waits, if Hermes answered. If the chat has missed the end of a turn, it is read again. That never ends a turn,
    /// and sends nothing. Returns whether it missed one, since Hermes may send nothing more of the chat over this
    /// connection then.
    pub fn compare(&mut self, resting: Option<&HashSet<ChatId>>, cx: &mut Context<Self>) -> bool {
        if self.gateway.is_none() || self.key.is_new() {
            return false;
        }
        let now = Instant::now();
        let is_busy = self.loading == Loading::Busy;
        if self.doubt.is_stuck(is_busy, now) {
            self.open(cx);
            return false;
        }
        // What is on its way isn't known to Hermes yet, or its answer says what became of it.
        if self.loading != Loading::Done || self.sending > 0 || self.is_preparing {
            return false;
        }
        let is_idle = resting.is_some_and(|chats| chats.contains(&self.session_id));
        let is_wrong = self.doubt.is_wrong(works(&self.transcript), is_idle, now);
        if is_wrong {
            self.doubt.keeps_place = true;
            self.open(cx);
        }
        is_wrong
    }

    /// Whether something would be lost or fail if the chat got another connection now.
    pub fn needs_connection(&self) -> bool {
        let is_reading = self.is_connected() && self.loading == Loading::Busy;
        // Its next command can come at any time.
        let may_use_computer = self.has_computer() && self.transcript.phase != Phase::Idle;
        is_reading
            || may_use_computer
            || self.is_sending()
            || self.is_preparing
            || self.attaching > 0
            || self.context.is_compressing()
            || self.goals.is_acting()
    }

    /// The chat gets another connection, while nothing is wrong with this one that the user could see. So all that the
    /// chat shows stays, and only what Hermes said in between is added.
    pub fn goes_on(&mut self) {
        self.goes_on = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn event(kind: &str, payload: Value) -> Event {
        Event { kind: kind.into(), payload, ..Event::default() }
    }

    const NEVER: [u64; 0] = [];

    /// Says after how many seconds the chat is read, if Hermes answers every `pause` seconds.
    fn reads(doubt: &mut Doubt, works: bool, answers: &[bool], pause: u64) -> Vec<u64> {
        let start = Instant::now();
        let times = (0..).step_by(pause as usize).zip(answers);
        let is_read = |(time, is_idle): &(u64, &bool)| {
            doubt.is_wrong(works, **is_idle, start + Duration::from_secs(*time))
        };
        times.filter(is_read).map(|(time, _)| time).collect()
    }

    #[test]
    fn a_chat_that_missed_the_end_is_read_once_within_a_minute() {
        assert_eq!(reads(&mut Doubt::default(), true, &[true; 900], 4), [32]);
        assert_eq!(reads(&mut Doubt::default(), true, &[true; 900], 20), [40]);
        // Hermes was away for long, and then says it twice in a row.
        assert_eq!(reads(&mut Doubt::default(), true, &[true; 2], 600), NEVER);
    }

    #[test]
    fn a_chat_that_works_or_rests_is_never_read() {
        assert_eq!(reads(&mut Doubt::default(), true, &[false; 900], 4), NEVER);
        assert_eq!(reads(&mut Doubt::default(), false, &[true; 900], 4), NEVER);
        // Many short turns, one after the other.
        let short = [true, true, true, false].repeat(200);
        assert_eq!(reads(&mut Doubt::default(), true, &short, 4), NEVER);
    }

    #[test]
    fn each_turn_can_be_read_again() {
        for has_started in [true, false] {
            let mut doubt = Doubt::default();
            assert_eq!(reads(&mut doubt, true, &[true; 100], 4).len(), 1);
            // Hermes says now this and now that, about the same turn.
            assert_eq!(reads(&mut doubt, true, &[[false; 20], [true; 20]].concat(), 4), NEVER);
            match has_started {
                true => doubt.heard(&event("message.start", json!({}))),
                false => assert_eq!(reads(&mut doubt, false, &[true], 4), NEVER),
            }
            assert_eq!(reads(&mut doubt, true, &[true; 100], 4).len(), 1);
        }
    }

    #[test]
    fn only_what_waits_for_hermes_counts_as_work() {
        let row =
            |status: &str| json!({"admission_id": "a", "input_id": "one", "status": status, "text": "one"});
        let info = |is_running: bool, rows: Value| {
            event("session.info", json!({"running": is_running, "pending": rows}))
        };
        let mut chat = Transcript::default();
        assert!(!works(&chat));
        chat.send(&"one".into(), "one".into(), 1.);
        assert!(works(&chat));
        chat.apply(&event("message.start", json!({})));
        chat.apply(&event("tool.start", json!({"tool_id": "t", "name": "terminal"})));
        assert!(works(&chat));
        let ask =
            json!({"kind": "clarify", "prompt_id": "p", "execution_generation": 3, "question": "Which?"});
        chat.apply(&event("clarify.request", ask));
        assert!(!chat.prompts.is_empty() && !works(&chat));
        chat.apply(&event("clarify.settled", json!({"prompt_id": "p"})));
        assert!(works(&chat));
        chat.apply(&info(false, json!([])));
        assert!(!works(&chat));
        chat.apply(&info(false, json!([row("queued")])));
        assert!(works(&chat));
        chat.apply(&info(false, json!([row("unknown")])));
        assert!(chat.lost.is_some() && !works(&chat));
    }

    #[test]
    fn reading_that_never_ends_begins_again() {
        let mut doubt = Doubt::default();
        let start = Instant::now();
        let mut stuck = |is_busy: bool, time: u64| doubt.is_stuck(is_busy, start + Duration::from_secs(time));
        assert!(!stuck(true, 0) && !stuck(true, 290));
        assert!(!stuck(false, 295) && !stuck(true, 310) && !stuck(true, 600));
        assert!(stuck(true, 610));
        // The next one has as long as the first.
        assert!(!stuck(true, 620) && !stuck(true, 900) && stuck(true, 920));
    }
}
