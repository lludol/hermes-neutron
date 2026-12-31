//! The messages that are sent again in the place of an earlier one. Hermes can't do that in one step: it first
//! forgets the earlier message, and then gets the new one like any other.
//!
//! What the user wrote is always in one place: in the chat, in the message box, or here. So it is on the disk
//! before Hermes is asked to forget anything, and until Hermes has it. The app can end at each moment, and an
//! answer can be lost or late. Then only the rows of the chat say what is true:
//!
//! - The earlier message is there. Nothing was sent, but Hermes may still forget it, until the chat has another
//!   revision than the one it was asked for.
//! - The new message is there, or waits for its turn. Hermes has it, so the copy isn't needed any more.
//! - Neither is there. The user decides what becomes of it. To send it again can't send it twice, since Hermes
//!   takes a message with the same id only once.

use super::{ChatKey, IMAGE_QUESTION};
use crate::{
    ids::{AdmissionId, SubmissionId},
    quote::Quote,
    refs::{self, Kept},
    store, transcript,
};
use anyhow::Result;
use gpui::{App, Global, SharedString};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{pin::Pin, sync::Arc};

/// Hermes has a message this many seconds after it went out, or never will.
pub const SETTLED: f64 = 60.;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resend {
    pub chat: ChatKey,
    /// How the chat was called, since Hermes may not list it any more. A field that comes later needs a default,
    /// or else the copies of an earlier version couldn't be read.
    #[serde(default)]
    pub title: SharedString,
    /// The earlier message, by its row.
    pub row: i64,
    /// The last row that the chat had when Hermes was asked. The new message comes after it, so the same words before
    /// that are another message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<i64>,
    /// If the earlier message only waits in the queue. Then `row` says nothing, and Hermes changes it in one step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
    /// The revision of the chat that Hermes was asked to change. It never changes another one. Without it, Hermes
    /// wasn't asked.
    pub revision: Option<u64>,
    /// What Hermes gets, with the id of the message.
    pub message: Value,
    /// Its new files. Hermes keeps pictures for a day only, so they are here too.
    pub files: Vec<File>,
    /// The message names all of its files, so that it can go out.
    pub is_whole: bool,
    /// The user changed it, and has to get it back if Hermes still has the earlier message.
    pub is_edited: bool,
    /// When it went out, in seconds since the Unix epoch. Without it, Hermes surely doesn't have it.
    pub sent_at: Option<f64>,
    #[serde(skip)]
    pub stage: Stage,
    /// Why it didn't work.
    #[serde(skip)]
    pub why: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    /// Its name among the files of the app.
    pub file: String,
}

/// A message of the queue. See `waiting.rs`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    /// What the gateway calls it.
    pub id: AdmissionId,
    /// It surely doesn't wait any more, so the new one never comes in its place.
    pub is_over: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Stage {
    /// The app is at it.
    Going,
    /// The rows of the chat have to say what became of it.
    #[default]
    Unclear,
    /// Hermes still has the earlier message.
    Old,
    /// Hermes has neither of them. Before it is settled, the new one can still arrive.
    Missing { is_settled: bool },
    /// Hermes doesn't have the chat any more.
    Gone,
}

/// Which of the two messages the chat has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Found {
    Old,
    New,
    Neither,
}

impl Resend {
    pub fn id(&self) -> SubmissionId {
        SubmissionId::new(self.message["submission_id"].as_str().unwrap_or_default())
    }

    /// Its files that Hermes keeps, and its words.
    pub fn parts(&self) -> (Vec<Kept>, String) {
        own_words(self.message["text"].as_str().unwrap_or_default())
    }

    /// The message that it answers.
    pub fn quote(&self) -> Option<Quote> {
        Quote::parse(&self.message["reply_to"])
    }

    /// Makes a normal message of it.
    pub fn drop_quote(&mut self) {
        self.message.as_object_mut().map(|message| message.remove("reply_to"));
    }

    /// Looks for the messages in a part of the chat. The newest one comes first, and there is no answer if an
    /// older part has to be looked at.
    pub fn look(&self, rows: &[Value]) -> Option<Found> {
        let (kept, words) = self.parts();
        let count = kept.len() + self.files.len();
        for row in rows.iter().rev() {
            if transcript::is_submission(row, &self.id()) {
                return Some(Found::New);
            }
            if self.waiting.is_some() {
                // Each Hermes that can change it says so, and the same words can be in an earlier message.
                continue;
            }
            if transcript::is_summary(row) {
                // The messages that Hermes kept beside it are shown before it, although they have higher numbers.
                continue;
            }
            // The calls of tools have no number.
            match row["row_id"].as_i64() {
                Some(id) if id == self.row => return Some(Found::Old),
                Some(id) if id < self.row => return Some(Found::Neither),
                Some(id) if self.last.is_some_and(|last| id <= last) => continue,
                _ => {}
            }
            // An older Hermes doesn't say what the app called a message, and another app may have sent the same.
            let mut parts = transcript::questions(row).into_iter().map(|text| own_words(&text));
            if parts.any(|(files, text)| text == words && files.len() == count) {
                return Some(Found::New);
            }
        }
        None
    }

    /// Takes over what the chat has, which was asked at `asked_at` when it had this revision. Returns whether
    /// the copy isn't needed any more.
    pub fn found(&mut self, found: Found, revision: Option<u64>, asked_at: f64) -> bool {
        self.stage = match found {
            Found::New => return true,
            Found::Old => Stage::Old,
            Found::Neither => {
                let is_settled = self.sent_at.is_none_or(|sent_at| (asked_at - sent_at).abs() >= SETTLED);
                Stage::Missing { is_settled }
            }
        };
        self.stage == Stage::Old && !self.is_edited && self.is_over(revision)
    }

    /// Whether Hermes can't forget the earlier message any more, if it is still there.
    pub fn is_over(&self, revision: Option<u64>) -> bool {
        self.waiting.is_some() || revision > self.revision
    }

    /// What the list says about its chat, if the user has to look at it.
    pub fn mark(&self) -> Option<&'static str> {
        match self.stage {
            Stage::Missing { is_settled: true } | Stage::Gone => Some("Not sent"),
            // The edit is only here.
            Stage::Old if self.is_edited => Some("Not sent"),
            Stage::Missing { is_settled: false } | Stage::Unclear => Some("Not sent?"),
            Stage::Going | Stage::Old => None,
        }
    }

    /// Hermes surely did nothing of what it was asked last. Before that, it may have been asked the same for the
    /// revision `earlier`, which can still happen. Returns whether the copy isn't needed any more. If the user
    /// changed the message, that is so only as long as `is_shown`.
    pub fn refused(&mut self, earlier: Option<u64>, is_shown: bool) -> bool {
        (self.stage, self.revision) = (Stage::Unclear, earlier);
        earlier.is_none() && (is_shown || !self.is_edited)
    }

    /// The user doesn't want to change the message any more. The copy stays while Hermes can still forget the
    /// earlier one. Returns whether it isn't needed any more.
    pub fn cancel(&mut self, revision: Option<u64>) -> bool {
        self.is_edited = false;
        self.stage == Stage::Old && self.is_over(revision)
    }

    /// Hermes says that it has forgotten a message. Returns whether the rows have to be read for it, also if
    /// that is going on, since they can be older.
    pub fn forgotten(&mut self, row: i64) -> bool {
        let is_it = self.row == row && matches!(self.stage, Stage::Old | Stage::Unclear);
        if is_it {
            self.stage = Stage::Unclear;
        }
        is_it
    }
}

/// The files that Hermes keeps of a message, and what the user wrote.
fn own_words(text: &str) -> (Vec<Kept>, String) {
    let (files, words) = refs::split_kept(text);
    // Hermes gets a question with pictures that came without words.
    (files, if words == IMAGE_QUESTION { String::new() } else { words })
}

/// The copies of all chats, one for each at most.
pub struct Resends(Vec<Resend>);

impl Global for Resends {}

/// New files for the disk, with their names there.
pub type Bytes = Vec<(String, Arc<Vec<u8>>)>;

impl Resends {
    /// Has to come before anything asks for them.
    pub fn init(cx: &mut App) {
        cx.set_global(Self(store::resends()));
    }

    pub fn of<'a>(chat: &ChatKey, cx: &'a App) -> Option<&'a Resend> {
        cx.global::<Self>().0.iter().find(|it| it.chat == *chat)
    }

    /// Hermes compressed a chat, which has another id now.
    pub fn moved(old: &ChatKey, new: &ChatKey, cx: &mut App) {
        if old.is_new() || Self::of(old, cx).is_none() || Self::of(new, cx).is_some() {
            return;
        }
        let all = &mut cx.global_mut::<Self>().0;
        all.iter_mut().filter(|it| it.chat == *old).for_each(|it| it.chat = new.clone());
        drop(store::save_resends(all.clone(), Bytes::new()));
    }

    pub fn all(cx: &App) -> &[Resend] {
        &cx.global::<Self>().0
    }

    /// Tries once more to save them.
    pub fn save_again(cx: &App) -> Saving {
        Box::pin(store::save_resends(Self::all(cx).to_vec(), Bytes::new()))
    }

    /// The copies that end with the app if the disk has only these.
    pub fn only_here<'a>(disk: &[Resend], cx: &'a App) -> impl Iterator<Item = &'a Resend> {
        Self::all(cx)
            .iter()
            .filter(|it| !disk.iter().any(|saved| saved.chat == it.chat && saved.id() == it.id()))
    }

    /// Takes a new copy instead of the one that the chat has. Nothing may be forgotten before it is saved.
    pub fn start(new: Resend, files: Bytes, cx: &mut App) -> impl Future<Output = Result<()>> + use<> {
        let all = &mut cx.global_mut::<Self>().0;
        all.retain(|it| it.chat != new.chat);
        all.push(new);
        store::save_resends(all.clone(), files)
    }

    /// Puts back what `start` has replaced, since the new copy with this id couldn't be saved. Hermes may still do
    /// what it was asked for the earlier one, and forget the message.
    pub fn take_back(chat: &ChatKey, id: &SubmissionId, earlier: Option<Resend>, cx: &mut App) {
        let resends = cx.global_mut::<Self>();
        resends.put_back(chat, id, earlier);
        drop(store::save_resends(resends.0.clone(), Bytes::new()));
    }

    fn put_back(&mut self, chat: &ChatKey, id: &SubmissionId, earlier: Option<Resend>) {
        let place = self.0.iter().position(|it| it.chat == *chat && it.id() == *id);
        if let Some(place) = place {
            self.0.splice(place..=place, earlier);
        }
    }

    /// Changes a copy, unless the chat has another one now.
    pub fn change(
        chat: &ChatKey,
        id: &SubmissionId,
        cx: &mut App,
        change: impl FnOnce(&mut Resend),
    ) -> Saving {
        let all = &mut cx.global_mut::<Self>().0;
        if let Some(it) = all.iter_mut().find(|it| it.chat == *chat && it.id() == *id) {
            change(it);
        }
        Box::pin(store::save_resends(all.clone(), Bytes::new()))
    }

    /// Hermes has refused what the app is at. See `Resend::refused`.
    pub fn refused(chat: &ChatKey, earlier: Option<u64>, cx: &mut App) {
        let copy = Self::of(chat, cx).filter(|it| it.stage == Stage::Going).map(|it| it.id());
        Self::settle(chat, copy, cx, |copy| copy.refused(earlier, true));
    }

    /// Changes a copy, and takes it away if `change` says that it isn't needed any more.
    pub fn settle(
        chat: &ChatKey,
        id: Option<SubmissionId>,
        cx: &mut App,
        change: impl FnOnce(&mut Resend) -> bool,
    ) {
        let Some(id) = id else { return };
        let mut is_done = false;
        drop(Self::change(chat, &id, cx, |copy| is_done = change(copy)));
        if is_done {
            Self::end(chat, &id, cx);
        }
    }

    /// The app is done with a copy, and only the rows of the chat can say what became of the message.
    pub fn doubt(chat: &ChatKey, cx: &mut App) {
        let copy = Self::of(chat, cx).filter(|it| it.stage == Stage::Going).map(|it| it.id());
        if let Some(id) = copy {
            drop(Self::change(chat, &id, cx, |copy| copy.stage = Stage::Unclear));
        }
    }

    /// Takes a copy away that isn't needed any more, with its files.
    pub fn end(chat: &ChatKey, id: &SubmissionId, cx: &mut App) {
        Self::retain(cx, |it| it.chat != *chat || it.id() != *id);
    }

    /// The same for all those of chats that are gone.
    pub fn retain(cx: &mut App, is_kept: impl Fn(&Resend) -> bool) {
        if cx.global::<Self>().0.iter().all(&is_kept) {
            return;
        }
        let all = &mut cx.global_mut::<Self>().0;
        all.retain(is_kept);
        drop(store::save_resends(all.clone(), Bytes::new()));
    }
}

/// It is saved also if nobody waits for it.
pub type Saving = Pin<Box<dyn Future<Output = Result<()>>>>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROW: i64 = 40;

    fn resend(text: &str) -> Resend {
        let chat = ChatKey { machine: "m".into(), profile: "p".into(), id: "c".into() };
        let message = json!({"session_id": "c", "profile": "p", "submission_id": "new", "text": text});
        Resend {
            chat,
            title: "Roof".into(),
            row: ROW,
            last: None,
            waiting: None,
            revision: Some(7),
            message,
            files: Vec::new(),
            is_whole: true,
            is_edited: false,
            sent_at: None,
            stage: Stage::Going,
            why: None,
        }
    }

    fn user(row: i64, text: &str) -> Value {
        json!({"role": "user", "row_id": row, "text": text})
    }

    fn sent(row: i64, text: &str, id: &str) -> Value {
        json!({"role": "user", "row_id": row, "text": text, "display_metadata": {"submission_id": id}})
    }

    fn reply(row: i64) -> Value {
        json!({"role": "assistant", "row_id": row, "text": "Hello."})
    }

    /// The quote is a part of the message on the disk, and what is sent again is the same.
    #[test]
    fn keeps_the_quote_on_the_disk() {
        let quote = json!({"author": "user", "excerpt": "One", "message_id": "m", "row_id": 1});
        let mut copy = resend("Read it");
        assert_eq!(copy.quote(), None);
        copy.message["reply_to"] = quote.clone();
        let mut read: Resend = serde_json::from_str(&serde_json::to_string(&copy).unwrap()).unwrap();
        assert_eq!((read.quote(), &read.message), (Quote::parse(&quote), &copy.message));
        read.drop_quote();
        assert_eq!(read.message, resend("Read it").message);
    }

    #[test]
    fn looks_until_it_is_sure() {
        let it = resend("Read it");
        let steps = json!({"role": "tool", "name": "terminal", "tool_call_id": "a", "content": "{}"});
        assert_eq!(it.look(&[user(ROW, "Read it"), steps.clone()]), Some(Found::Old));
        // The turn has more rows than one page.
        assert_eq!(it.look(&[steps.clone(), reply(90)]), None);
        assert_eq!(it.look(&[]), None);
        // Another app wrote something after it.
        assert_eq!(it.look(&[user(80, "From my phone"), reply(81)]), None);
        assert_eq!(it.look(&[user(ROW, "Read it"), user(80, "From my phone")]), Some(Found::Old));
        // Rows before it are there, and it isn't.
        assert_eq!(it.look(&[user(20, "Hi"), reply(21), user(80, "From my phone")]), Some(Found::Neither));
        assert_eq!(it.look(&[reply(21)]), Some(Found::Neither));
    }

    #[test]
    fn the_same_words_before_it_went_out_are_another_message() {
        let rows = [user(20, "Hi"), user(ROW, "Go on"), reply(41), user(42, "Go on"), reply(43)];
        let it = Resend { last: Some(43), ..resend("Go on") };
        assert_eq!(it.look(&rows), Some(Found::Old), "all of them are still there");
        assert_eq!(it.look(&rows[3..]), None);
        assert_eq!(it.look(&rows[..1]), Some(Found::Neither));
        assert_eq!(it.look(&[user(20, "Hi"), user(44, "Go on")]), Some(Found::New));
        // A copy of an earlier version doesn't have it.
        let saved = serde_json::to_string(&resend("Go on")).unwrap();
        assert!(!saved.contains("last"));
        assert_eq!(serde_json::from_str::<Resend>(&saved).unwrap().last, None);
    }

    #[test]
    fn the_summary_of_a_compressed_chat_is_no_older_message() {
        let summary =
            json!({"role": "system", "row_kind": "compaction", "row_id": 30, "text": "They talked."});
        let it = resend("Read it");
        assert_eq!(it.look(&[user(20, "Hi"), user(ROW, "Read it"), summary.clone()]), Some(Found::Old));
        assert_eq!(it.look(&[user(20, "Hi"), summary]), Some(Found::Neither));
    }

    #[test]
    fn finds_what_arrived() {
        let it = resend("@file:/a.txt\n\nRead it");
        let rows = [user(20, "Hi"), reply(21), sent(80, "@file:/a.txt\n\nRead it", "new"), user(90, "And?")];
        assert_eq!(it.look(&rows), Some(Found::New));
        // An older Hermes doesn't say what the app called it, and another app may have sent it again.
        let same = "@file:/a.txt\n\nRead it";
        assert_eq!(it.look(&[user(20, "Hi"), user(80, same)]), Some(Found::New));
        assert_eq!(it.look(&[user(20, "Hi"), sent(80, same, "other")]), Some(Found::New));
        assert_eq!(it.look(&[user(20, "Hi"), user(80, "Read it")]), Some(Found::Neither), "without the file");
        assert_eq!(it.look(&[user(20, "Read it")]), Some(Found::Neither), "that is an earlier one");
    }

    #[test]
    fn finds_a_message_that_was_joined_with_news() {
        let it = resend("Read it");
        let text = "[User message]\nRead it\n\n[Internal notification, not user input]\n[IMPORTANT: Background \
            process p1 completed normally (exit code 0).\nCommand: make\nOutput:\nok]\n\n\
            [INTERNAL NOTIFICATION — generated by the Hermes gateway, not written by a human user.]";
        let mut row = user(80, text);
        assert_eq!(it.look(&[user(20, "Hi"), row.clone()]), Some(Found::New), "an older Hermes");
        row["display_metadata"] = json!({"submission_id": "other", "submission_ids": ["other", "new"]});
        assert_eq!(it.look(&[user(20, "Hi"), row]), Some(Found::New));
    }

    /// The words are lost if the copy is gone while Hermes can still forget the message.
    #[test]
    fn stays_while_hermes_can_still_forget_the_message() {
        let mut it = resend("Read it");
        assert!(!it.found(Found::Old, Some(7), 1000.));
        assert_eq!(it.stage, Stage::Old);
        // It did so at last.
        assert!(!it.found(Found::Neither, Some(8), 1100.));
        assert_eq!(it.stage, Stage::Missing { is_settled: true });
        // Or the chat went on, so that it never will.
        let mut it = resend("Read it");
        assert!(it.found(Found::Old, Some(8), 1000.));
        // What the user changed isn't in Hermes, so it has to go back to the message box first.
        let mut it = Resend { is_edited: true, ..resend("Read them") };
        assert!(!it.found(Found::Old, Some(8), 1000.) && it.is_over(Some(8)) && !it.is_over(Some(7)));
    }

    #[test]
    fn a_message_that_went_out_can_be_late() {
        let mut it = Resend { sent_at: Some(1000.), ..resend("Read it") };
        assert!(!it.found(Found::Neither, Some(8), 1010.));
        assert_eq!(it.stage, Stage::Missing { is_settled: false });
        assert!(!it.found(Found::Neither, Some(8), 1060.));
        assert_eq!(it.stage, Stage::Missing { is_settled: true });
        assert!(it.found(Found::New, Some(9), 1061.));
        // The clock was set back meanwhile.
        assert!(!it.found(Found::Neither, Some(8), 10.));
        assert_eq!(it.stage, Stage::Missing { is_settled: true });
    }

    #[test]
    fn says_so_wherever_the_user_has_to_look() {
        let mark = |stage, is_edited| Resend { stage, is_edited, ..resend("Read it") }.mark();
        assert_eq!(mark(Stage::Gone, false), Some("Not sent"));
        // Hermes has the message, but not what the user made of it.
        assert_eq!((mark(Stage::Old, false), mark(Stage::Old, true)), (None, Some("Not sent")));
        assert_eq!(mark(Stage::Going, true), None);
    }

    #[test]
    fn goes_away_when_hermes_refuses() {
        let going = |is_edited| Resend { is_edited, ..resend("Read it") };
        assert!(going(false).refused(None, true) && going(false).refused(None, false));
        // What the user changed is in the message box, or only here if the chat was left.
        assert!(going(true).refused(None, true));
        let mut left = going(true);
        assert!(!left.refused(None, false) && !left.found(Found::Old, Some(7), 1000.));
        assert!(left.is_over(Some(7)), "it isn't needed once it is back in the message box");
        // Hermes may still do what it was asked before.
        let mut again = Resend { revision: Some(9), ..going(false) };
        assert!(!again.refused(Some(7), true));
        assert_eq!((again.stage, again.revision), (Stage::Unclear, Some(7)));
    }

    #[test]
    fn a_cancelled_edit_does_not_come_back() {
        let mut it = Resend { is_edited: true, stage: Stage::Old, ..resend("Read them") };
        assert!(!it.cancel(Some(7)), "Hermes can still forget the old message");
        assert!(!it.is_edited && it.mark().is_none());
        let saved: Resend = serde_json::from_str(&serde_json::to_string(&it).unwrap()).unwrap();
        assert!(!saved.is_edited);
        let mut late = it.clone();
        assert!(!late.found(Found::Neither, Some(8), 1000.) && late.mark().is_some());
        assert!(it.found(Found::Old, Some(8), 1000.));
        let mut over = Resend { is_edited: true, stage: Stage::Old, ..resend("Read them") };
        assert!(over.cancel(Some(8)));
    }

    #[test]
    fn the_earlier_copy_comes_back_if_the_new_one_cannot_be_saved() {
        let earlier = Resend { stage: Stage::Old, ..resend("Read it") };
        let mut new = Resend { revision: Some(8), ..resend("Read it") };
        new.message["submission_id"] = "newer".into();
        let mut other = resend("Hi");
        other.chat.id = "other".into();
        let (chat, id) = (new.chat.clone(), new.id().to_owned());
        let mut all = Resends(vec![other.clone(), new.clone()]);
        all.put_back(&chat, &id, Some(earlier.clone()));
        assert_eq!(all.0, [other.clone(), earlier.clone()]);
        // The machine was removed meanwhile, and all that belongs to it.
        let mut all = Resends(vec![other.clone()]);
        all.put_back(&chat, &id, Some(earlier));
        assert_eq!(all.0, [other.clone()]);
        let mut all = Resends(vec![other.clone(), new]);
        all.put_back(&chat, &id, None);
        assert_eq!(all.0, [other]);
    }

    #[test]
    fn looks_again_if_the_message_goes_meanwhile() {
        let at = |stage| Resend { stage, ..resend("Read it") };
        assert!(at(Stage::Old).forgotten(ROW) && !at(Stage::Old).forgotten(ROW + 1));
        assert!(at(Stage::Unclear).forgotten(ROW), "the rows that are being read can be older");
        assert!(!at(Stage::Going).forgotten(ROW) && !at(Stage::Missing { is_settled: true }).forgotten(ROW));
    }

    /// Goes through all orders in which the app can end, answers can be lost and Hermes can be late.
    #[test]
    fn the_words_are_always_somewhere() {
        // What Hermes does with each of the two steps, and when.
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Step {
            AtOnce,
            Late,
            Never,
        }
        let steps = [Step::AtOnce, Step::Late, Step::Never];
        let all = steps.into_iter().flat_map(|it| steps.map(|other| (it, other)));
        // The user can also go back to a message that has others after it, one of them with the same words.
        for ((forgets, takes), is_middle) in all.flat_map(|it| [(it, false), (it, true)]) {
            let mut hermes = vec![user(20, "Hi"), user(ROW, "Read it")];
            if is_middle {
                hermes.extend([reply(41), user(42, "Read it"), reply(43)]);
            }
            let last = is_middle.then_some(43);
            let mut disk = Some(serde_json::to_string(&Resend { last, ..resend("Read it") }).unwrap());
            let mut revision = 7;
            let mut is_sent = false;
            for time in 0..4 {
                // Hermes works on what it got, at once or before the chat is read for the second time.
                let is_now = |step| step == Step::AtOnce || step == Step::Late && time == 1;
                if is_now(forgets) && hermes.iter().any(|row| row["row_id"] == ROW) {
                    hermes.truncate(1);
                    revision += 1;
                }
                if is_sent && is_now(takes) && !hermes.iter().any(|row| row["row_id"] == 80) {
                    hermes.push(sent(80, "Read it", "new"));
                }
                // The app starts, and reads the chat.
                let Some(copy) = &disk else { break };
                let mut copy: Resend = serde_json::from_str(copy).unwrap();
                assert_eq!(copy.stage, Stage::Unclear);
                let found = copy.look(&hermes).unwrap_or(Found::Neither);
                let is_done = copy.found(found, Some(revision), 1000. + 100. * time as f64);
                let has = |row: i64| hermes.iter().any(|it| it["row_id"] == row);
                assert!(!is_done || has(ROW) || has(80), "{forgets:?} {takes:?}: the words are lost");
                let is_offered = matches!(copy.stage, Stage::Missing { .. });
                assert!(!is_offered || is_done || !has(ROW) && !has(80), "Hermes still has it");
                if !is_done && is_offered {
                    // The user sends it, but the app ends before the answer.
                    (copy.sent_at, is_sent) = (Some(1000. + 100. * time as f64), true);
                }
                disk = (!is_done).then(|| serde_json::to_string(&copy).unwrap());
            }
            let count = hermes.iter().filter(|row| row["row_id"] == ROW || row["row_id"] == 80).count();
            assert!(count + usize::from(disk.is_some()) >= 1 && count <= 1, "{forgets:?} {takes:?}");
        }
    }

    #[test]
    fn has_its_files_and_words() {
        let mut it = resend("@file:/a.txt\n\nRead it");
        assert_eq!(it.parts(), (vec![Kept { path: "/a.txt".into(), is_seen: false }], "Read it".into()));
        it.message["text"] = IMAGE_QUESTION.into();
        assert_eq!(it.parts(), (Vec::new(), String::new()));
    }
}
