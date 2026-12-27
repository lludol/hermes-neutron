//! Dictating. The user speaks, Hermes writes it down, and the words go into the message box, where the user still can
//! change them. They are never sent by themselves.
//!
//! What was said stays in memory until it is text or the user throws it away, whatever goes wrong. Hermes gets it only
//! by a click or a key for that, once for each, since it can cost money.

use super::{ChatEvent, ChatView, elapsed, guard::LOOK};
use crate::{
    aside::About,
    ids::{AdmissionId, RequestId},
    theme::{Theme, icon_slot, loader, title_tooltip},
    voice::{
        self, Failure, Service, Voice,
        record::{LONGEST, Recorder, Take, Why},
        words,
    },
};
use gpui::{
    AnyElement, Context, Div, Entity, EntityInputHandler, SharedString, Task, Window, div, prelude::*,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::TextareaState,
};
use std::time::{Duration, Instant};

/// How often the line of a recording is drawn again. The microphone goes off if it isn't.
const TICK: Duration = Duration::from_millis(500);

/// From here on, the line says when the recording ends.
const NEAR_END: Duration = Duration::from_secs(30);

/// After this long without anything to be heard, the line says so.
const QUIET: Duration = Duration::from_secs(3);

/// A key that is held down comes again and again, and must not end what it began.
const KEY_REPEATS: Duration = Duration::from_millis(700);

/// A program that ends this early never had the microphone.
const TOO_SHORT: Duration = Duration::from_millis(300);

const KEY: &str = if cfg!(target_os = "macos") { "Cmd+Shift+D" } else { "Ctrl+Shift+D" };

const NOTHING: &str = "Nothing was heard. Look in the sound settings of your computer whether the right microphone \
    is on.";
const NO_MICROPHONE: &str = "No microphone sends any sound. Look in the sound settings of your computer.";
const NO_START: &str = "The recording didn't start. Look in the sound settings of your computer whether there is a \
    microphone.";
const FIRST: &str = "First write down or throw away what you said";
const COSTS: &str = "It may have been written down all the same, so another try can cost again.";

/// What the words are for. It is what the user saw when the recording began.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Meant {
    #[default]
    Message,
    /// A question of Hermes.
    Answer(RequestId),
    /// A change of this waiting message.
    Change(AdmissionId),
    /// A change of the last message, which is in this row.
    Rewrite(i64),
    /// A question on the side, which has a field of its own.
    Aside,
}

#[derive(Default)]
pub(super) struct Dictation {
    stage: Stage,
    meant: Meant,
    /// Why the last recording didn't become text.
    pub error: Option<SharedString>,
    key_at: Option<Instant>,
    /// When it stopped without the user, whose next Enter may still be meant for it.
    ended_at: Option<Instant>,
}

#[derive(Default)]
enum Stage {
    #[default]
    Off,
    /// The microphone is being turned on.
    Starting { _task: Task<()> },
    /// The microphone is on, and the task looks after it.
    On(Recorder, Task<()>),
    /// Hermes writes it down.
    Writing(Said, Task<()>),
    /// It waits for the user.
    Held(Said),
    /// The words wait until the message box can take them.
    Ready(String),
}

/// Something that was said, with what there is to know about it.
#[derive(Clone)]
pub struct Said {
    take: Take,
    note: Option<SharedString>,
    /// Hermes was asked to write it down before.
    was_sent: bool,
    /// What it is for, while the chat isn't open.
    meant: Meant,
}

/// What to do with a recording that the user didn't end.
fn went_off(why: Why, take: &Take) -> Result<&'static str, &'static str> {
    match why {
        Why::NoSound => Err(NO_MICROPHONE),
        Why::Ended if take.length() < TOO_SHORT => Err(NO_START),
        _ if take.is_silent() => Err(NOTHING),
        Why::Longest => Ok("More doesn't fit"),
        Why::Unseen => Ok("Stopped, as this chat wasn't in view"),
        Why::Slept => Ok("Stopped, as the computer slept"),
        Why::Ended => Ok("The microphone went off"),
    }
}

/// What the line of a recording says, besides its time.
fn status(length: Duration, is_heard: bool, place: &str) -> String {
    let left = LONGEST.saturating_sub(length);
    match () {
        _ if left <= NEAR_END => format!("Ends in {}", elapsed(left.as_secs_f64())),
        _ if !is_heard && length >= QUIET => "Nothing is heard".into(),
        _ => format!("Recording · {place}"),
    }
}

impl Dictation {
    /// The microphone is on, or is being turned on.
    pub fn is_on(&self) -> bool {
        matches!(self.stage, Stage::Starting { .. } | Stage::On(..))
    }

    /// Words are on their way into the message box.
    pub fn is_busy(&self) -> bool {
        self.is_on() || matches!(self.stage, Stage::Writing(..) | Stage::Ready(_))
    }

    /// Why nothing can be sent now from the message box, or from the field for questions on the side, since words for it
    /// are still missing. What Hermes couldn't write down doesn't keep the user from sending what they typed.
    pub fn blocks_sending(&self, is_aside: bool) -> Option<&'static str> {
        match &self.stage {
            _ if !self.is_for(is_aside) => None,
            Stage::Held(said) if !said.was_sent => Some(FIRST),
            _ => self.is_busy().then_some("You can send this once your words are written down"),
        }
    }

    fn is_for(&self, is_aside: bool) -> bool {
        is_aside == (self.meant == Meant::Aside)
    }

    /// Whether Enter was pressed for a recording that has just ended by itself.
    fn has_just_ended(&self) -> bool {
        self.ended_at.is_some_and(|at| at.elapsed() < LOOK)
    }

    /// There is something that was said, and that would be lost with the chat.
    pub fn has_words(&self) -> bool {
        !matches!(self.stage, Stage::Off | Stage::Starting { .. })
    }

    fn hold(&mut self, take: Take, note: &str) {
        let (note, meant) = (Some(note.to_owned().into()), Meant::default());
        self.stage = Stage::Held(Said { take, note, was_sent: false, meant });
    }

    /// Turns the microphone off, and keeps what was said.
    fn stop(&mut self, note: &str) {
        match std::mem::take(&mut self.stage) {
            Stage::On(recorder, _) => {
                let take = recorder.stop();
                if !take.is_silent() {
                    self.hold(take, note);
                }
            }
            Stage::Starting { .. } => {}
            other => self.stage = other,
        }
    }

    /// What was said and what is written down of it, for when the chat is left.
    pub fn take(&mut self) -> (Option<Said>, Option<String>) {
        self.stop("Not written down yet");
        let meant = std::mem::take(&mut self.meant);
        match std::mem::take(&mut self.stage) {
            Stage::Writing(said, _) => {
                (Some(Said { note: Some("Not written down here".into()), meant, ..said }), None)
            }
            Stage::Held(said) => (Some(Said { meant, ..said }), None),
            Stage::Ready(text) => (None, Some(text)),
            Stage::Off | Stage::Starting { .. } | Stage::On(..) => (None, None),
        }
    }

    pub fn put_back(&mut self, mut said: Option<Said>) {
        self.meant = said.as_mut().map(|said| std::mem::take(&mut said.meant)).unwrap_or_default();
        self.stage = said.map_or(Stage::Off, Stage::Held);
    }
}

impl ChatView {
    /// Whether something that the user said is only here.
    pub fn has_words(&self) -> bool {
        self.speech.dictation.has_words()
    }

    pub fn is_listening(&self) -> bool {
        self.speech.dictation.is_on()
    }

    /// The user pressed the key for it.
    pub fn dictate_by_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let before = self.speech.dictation.key_at.replace(now);
        if before.is_none_or(|before| now - before > KEY_REPEATS) {
            let is_aside = self.is_in_side_field(window, cx);
            self.dictate(is_aside, window, cx);
        }
    }

    /// Does the next step: turns the microphone on, or has what was said written down.
    /// Only a key in the field for questions on the side is for that. All else is for the message box.
    fn dictate(&mut self, is_aside: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.speech.dictation.stage {
            Stage::Off => {
                let meant = if is_aside { Meant::Aside } else { self.box_is_for() };
                self.start_listening(meant, cx);
            }
            Stage::On(..) => self.finish_dictation(window, cx),
            Stage::Held(_) => self.write_down(window, cx),
            Stage::Starting { .. } | Stage::Writing(..) | Stage::Ready(_) => {}
        }
        match is_aside || self.speech.dictation.has_words() && self.speech.dictation.is_for(true) {
            true => self.open_side(window, cx),
            false => self.focus(window, cx),
        }
    }

    /// Enter ends a recording for its field, and sends nothing as long as words are missing there. Returns whether it did
    /// that.
    pub(super) fn finish_by_enter(
        &mut self,
        is_aside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.speech.dictation.is_for(is_aside) {
            return false;
        }
        if matches!(self.speech.dictation.stage, Stage::On(..)) {
            self.finish_dictation(window, cx);
            return true;
        }
        let dictation = &self.speech.dictation;
        dictation.blocks_sending(is_aside).is_some() || dictation.has_just_ended()
    }

    /// Only for a click or a key. There is one microphone, and nothing is read aloud into it.
    fn start_listening(&mut self, meant: Meant, cx: &mut Context<Self>) {
        if self.speech.offer.dictates.is_none() || !self.is_connected() {
            return;
        }
        self.quiet(cx);
        self.ask_offer(cx);
        let recorder = cx.background_spawn(async { Recorder::start() });
        let starting = cx.spawn(async move |this, cx| {
            let recorder = recorder.await;
            this.update(cx, |this, cx| {
                match recorder {
                    Ok(recorder) => this.speech.dictation.stage = Stage::On(recorder, this.watch(cx)),
                    Err(_) => {
                        this.speech.dictation.stage = Stage::Off;
                        this.speech.dictation.error = Some(NO_START.into());
                    }
                }
                this.voice_changed(cx);
            })
            .ok();
        });
        let key_at = self.speech.dictation.key_at;
        self.speech.dictation =
            Dictation { stage: Stage::Starting { _task: starting }, meant, key_at, ..Default::default() };
        Voice::listen(cx.weak_entity(), cx);
        self.voice_changed(cx);
    }

    /// Draws the line again and again, and hears when the microphone goes off.
    fn watch(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let is_on = this.update(cx, |this, cx| {
                    let Stage::On(recorder, _) = &this.speech.dictation.stage else { return false };
                    let over = recorder.over();
                    if let Some(why) = over {
                        this.listening_ended(why, cx);
                    }
                    cx.notify();
                    over.is_none()
                });
                if !matches!(is_on, Ok(true)) {
                    return;
                }
            }
        })
    }

    fn listening_ended(&mut self, why: Why, cx: &mut Context<Self>) {
        let dictation = &mut self.speech.dictation;
        let Stage::On(recorder, looking) = std::mem::take(&mut dictation.stage) else { return };
        // This is what runs now.
        looking.detach();
        let take = recorder.stop();
        dictation.ended_at = Some(Instant::now());
        match went_off(why, &take) {
            Ok(note) => dictation.hold(take, note),
            Err(error) => dictation.error = Some(error.into()),
        }
        self.voice_changed(cx);
    }

    /// Turns the microphone off without the user, who can still have it written down.
    pub fn stop_listening(&mut self, note: &str, cx: &mut Context<Self>) {
        if self.is_listening() {
            self.speech.dictation.stop(note);
            self.voice_changed(cx);
        }
    }

    fn throw_away(&mut self, cx: &mut Context<Self>) {
        self.speech.dictation.stage = Stage::Off;
        self.speech.dictation.error = None;
        self.voice_changed(cx);
    }

    /// The user has said everything. A recording with nothing in it isn't sent, since it could cost money.
    fn finish_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.speech.dictation.stop("Not written down yet");
        if self.has_words() {
            self.write_down(window, cx);
        } else {
            self.speech.dictation.error = Some(NOTHING.into());
        }
        self.voice_changed(cx);
    }

    /// Has Hermes write down what was said, once. Only for a click or a key.
    fn write_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone().filter(|_| self.is_connected()) else { return };
        let dictation = &mut self.speech.dictation;
        let said = match std::mem::take(&mut dictation.stage) {
            Stage::Held(said) => Said { was_sent: true, ..said },
            other => return dictation.stage = other,
        };
        dictation.error = None;
        let (take, profile) = (said.take.clone(), self.key.profile.clone());
        let answer =
            session.aside(About::Dictation, move |session| voice::write_down(session, &profile, &take));
        let writing = cx.spawn_in(window, async move |this, cx| {
            let lost = |_| Err(Failure { why: "There was no answer.".into(), may_have_cost: true });
            let answer = answer.await.unwrap_or_else(lost);
            this.update_in(cx, |this, window, cx| this.written_down(answer, window, cx)).ok();
        });
        dictation.stage = Stage::Writing(said, writing);
        cx.notify();
    }

    fn written_down(&mut self, answer: Result<String, Failure>, window: &mut Window, cx: &mut Context<Self>) {
        let dictation = &mut self.speech.dictation;
        let Stage::Writing(said, writing) = std::mem::take(&mut dictation.stage) else { return };
        // This is what runs now.
        writing.detach();
        // On the machine of Hermes, nobody asks for money.
        let is_free = self.speech.offer.dictates == Some(Service::Machine);
        dictation.ended_at = answer.as_ref().map_or(true, String::is_empty).then(Instant::now);
        match answer {
            Ok(text) if text.is_empty() => {
                dictation.stage = Stage::Held(Said { note: Some("Hermes heard no words".into()), ..said });
            }
            Ok(text) => dictation.stage = Stage::Ready(text),
            Err(Failure { why, may_have_cost }) => {
                let end = if why.ends_with(['.', '!', '?']) { "" } else { "." };
                let more = if may_have_cost && !is_free { format!(" {COSTS}") } else { String::new() };
                dictation.error = Some(format!("Hermes didn't write it down. {why}{end}{more}").into());
                dictation.stage = Stage::Held(Said { note: None, ..said });
            }
        }
        self.insert_dictated(window, cx);
        cx.notify();
    }

    /// Puts what was written down at the cursor, in one step for “Undo”. While the text of the box is being sent or
    /// saved, it waits. Words for a question on the side bring its card back if the user has closed it.
    pub(super) fn insert_dictated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_aside = self.speech.dictation.meant == Meant::Aside;
        let is_waiting = self.is_preparing && !is_aside;
        if is_waiting || !matches!(self.speech.dictation.stage, Stage::Ready(_)) {
            return;
        }
        let Stage::Ready(said) = std::mem::take(&mut self.speech.dictation.stage) else { return };
        let meant = std::mem::take(&mut self.speech.dictation.meant);
        if is_aside {
            let field = self.show_side(window, cx);
            insert(&field, &said, window, cx);
        } else if self.takes_dictated(&meant, &said) {
            insert(&self.composer.clone(), &said, window, cx);
        }
        cx.notify();
    }

    pub(super) fn dictate_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Button> {
        let (place, _) = self.speech.offer.dictates.as_ref()?.hears();
        let dictation = &self.speech.dictation;
        let (tooltip, color) = match dictation.stage {
            Stage::On(..) => (format!("Write it down ({KEY})"), Some(theme.warning)),
            Stage::Held(_) => (FIRST.into(), None),
            _ => (format!("Dictate, {place} ({KEY})"), None),
        };
        let icon = Icon::new(IconName::Mic);
        // The microphone can always be turned off, also without a connection.
        let is_on = matches!(dictation.stage, Stage::On(..));
        let is_waiting = dictation.has_words() || !self.is_connected();
        let button = Button::new("dictate").small().ghost().flex_none().tooltip(tooltip);
        Some(
            button
                .icon(color.into_iter().fold(icon, |icon, color| icon.text_color(color)))
                .disabled(is_waiting && !is_on)
                .on_click(cx.listener(|this, _, window, cx| this.dictate(false, window, cx))),
        )
    }

    /// Says that the microphone is on, or what is with something that was said.
    pub(super) fn dictation_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let microphone = |color| Icon::new(IconName::Mic).xsmall().text_color(color).into_any_element();
        let act = |label: &'static str, tooltip: SharedString, cx: &mut Context<Self>| {
            let button =
                Button::new("write-down").outline().xsmall().flex_none().label(label).tooltip(tooltip);
            button
                .disabled(!self.is_connected() && !self.is_listening())
                .on_click(cx.listener(|this, _, window, cx| this.dictate(false, window, cx)))
        };
        let service = self.speech.offer.dictates.as_ref().unwrap_or(&Service::Other);
        let (place, about) = service.hears();
        let time = |length: Duration| Some(elapsed(length.as_secs_f64()));
        let mut color = theme.muted;
        let (icon, time, text, whole, button): (AnyElement, _, SharedString, SharedString, _) =
            match &self.speech.dictation.stage {
                Stage::Off => return None,
                Stage::Starting { .. } => {
                    let text = SharedString::from("Turning the microphone on");
                    (loader(12., theme.accent).into_any_element(), None, text.clone(), text, None)
                }
                Stage::On(recorder, _) => {
                    // Without this, the microphone goes off.
                    recorder.seen();
                    color = theme.warning;
                    let (length, is_heard) = recorder.progress();
                    let place = match self.speech.dictation.meant {
                        Meant::Aside => format!("a question on the side, {place}"),
                        _ => place.to_string(),
                    };
                    let text = status(length, is_heard, &place);
                    let whole = format!("{text}\n{about}").into();
                    let done = act("Done", format!("Write it down (Enter or {KEY})").into(), cx);
                    (microphone(color), time(length), text.into(), whole, Some(done))
                }
                Stage::Writing(said, _) => {
                    let text = SharedString::from("Writing it down");
                    let icon = loader(12., theme.accent).into_any_element();
                    (icon, time(said.take.length()), text, about, None)
                }
                Stage::Ready(_) => {
                    let text = SharedString::from("Waiting for the message box");
                    (loader(12., theme.accent).into_any_element(), None, text.clone(), text, None)
                }
                Stage::Held(said) => {
                    let label = if said.was_sent { "Try again" } else { "Write it down" };
                    let text = said.note.clone().unwrap_or_else(|| "Not written down".into());
                    let whole = format!("{text}\n{about}").into();
                    let again = act(label, format!("Send it to Hermes ({KEY})").into(), cx);
                    (microphone(color), time(said.take.length()), text, whole, Some(again))
                }
            };
        let throw = Button::new("throw-away").ghost().xsmall().flex_none().icon(IconName::Close);
        let throw =
            throw.tooltip("Throw it away").on_click(cx.listener(|this, _, _, cx| this.throw_away(cx)));
        // In a narrow tile, only the time and the buttons may have space.
        let text = div()
            .id("dictation")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .tooltip(title_tooltip(whole))
            .child(icon_slot().child(icon))
            .children(time.map(|time| div().flex_none().child(time)))
            .child(div().flex_1().min_w_0().truncate().child(text));
        let line = div().flex().items_center().gap_2().px_2().text_xs().text_color(color);
        // It stays in its place when the other one goes, or a second click on that would throw the words away.
        Some(line.child(text).children(button).child(throw))
    }

    /// The tab shows who has the microphone or the voice.
    pub(super) fn voice_changed(&mut self, cx: &mut Context<Self>) {
        self.redraw(cx);
        cx.emit(ChatEvent::Changed);
    }
}

fn insert(field: &Entity<TextareaState>, said: &str, window: &mut Window, cx: &mut Context<ChatView>) {
    field.update(cx, |field, cx| {
        field.unmark_text(window, cx);
        let (range, new) = words::insertion(&field.value(), field.cursor(), said);
        let cursor = range.start + new.len();
        field.begin_undo_group();
        field.set_selected_range(range, cx);
        field.replace(new, window, cx);
        field.set_selected_range(cursor..cursor, cx);
        field.end_undo_group();
    });
}

#[cfg(test)]
mod tests {
    use super::{super::answer::Unsent, *};

    #[test]
    fn the_line_says_what_matters_most() {
        let second = Duration::from_secs(1);
        assert_eq!(status(second, false, "goes to Groq"), "Recording · goes to Groq");
        assert_eq!(status(4 * second, false, "goes to Groq"), "Nothing is heard");
        assert_eq!(status(4 * second, true, "goes to Groq"), "Recording · goes to Groq");
        assert_eq!(status(LONGEST - 20 * second, true, "goes to Groq"), "Ends in 20s");
        assert_eq!(status(LONGEST + second, true, "goes to Groq"), "Ends in 0s");
    }

    #[test]
    fn what_was_said_is_kept_whatever_ends_it() {
        let loud = Take::of(&[3000; 16_000]);
        for why in [Why::Longest, Why::Unseen, Why::Slept, Why::Ended] {
            assert!(went_off(why, &loud).is_ok(), "{why:?}");
        }
        let quiet = Take::of(&[1; 16_000]);
        assert_eq!(went_off(Why::Unseen, &quiet), Err(NOTHING));
        assert_eq!(went_off(Why::Ended, &Take::of(&[])), Err(NO_START));
        assert_eq!(went_off(Why::NoSound, &Take::of(&[])), Err(NO_MICROPHONE));
    }

    #[test]
    fn words_go_with_a_chat_that_is_left() {
        let said =
            || Said { take: Take::of(&[3000; 16_000]), note: None, was_sent: false, meant: Meant::Message };
        let mut dictation = Dictation::default();
        assert!(!dictation.has_words());
        for stage in [Stage::Held(said()), Stage::Writing(said(), Task::ready(()))] {
            dictation.stage = stage;
            assert!(dictation.has_words());
            let (left, text) = dictation.take();
            assert!(left.is_some() && text.is_none() && !dictation.has_words());
            dictation.put_back(left);
            assert!(dictation.has_words() && !dictation.is_busy());
        }
        dictation.stage = Stage::Ready("Hello".into());
        assert_eq!(dictation.take().1.as_deref(), Some("Hello"));
    }

    #[test]
    fn a_chat_that_is_left_knows_what_the_words_are_for() {
        let mut dictation = Dictation { meant: Meant::Answer("a".into()), ..Default::default() };
        dictation.hold(Take::of(&[3000; 16_000]), "");
        let (said, _) = dictation.take();
        let left = Unsent { title: "New chat".into(), said, ..Default::default() };
        assert_eq!(left.title_if_said(), Some("New chat".into()), "the app asks before it is lost");
        let mut again = Dictation::default();
        again.put_back(left.said);
        assert_eq!(again.meant, Meant::Answer("a".into()));
        assert_eq!(Unsent { text: "Hello".into(), ..Default::default() }.title_if_said(), None);
    }

    #[test]
    fn nothing_is_sent_while_words_are_missing() {
        let mut dictation = Dictation::default();
        assert_eq!(dictation.blocks_sending(false), None);
        // It ended by itself, and the user didn't see that yet.
        dictation.hold(Take::of(&[3000; 16_000]), "More doesn't fit");
        assert_eq!(dictation.blocks_sending(false), Some(FIRST));
        let said =
            Said { take: Take::of(&[3000; 16_000]), note: None, was_sent: false, meant: Meant::Message };
        dictation.stage = Stage::Writing(said.clone(), Task::ready(()));
        assert!(dictation.blocks_sending(false).is_some());
        dictation.stage = Stage::Held(Said { was_sent: true, ..said });
        assert_eq!(dictation.blocks_sending(false), None, "what is typed can go out without it");
        assert!(!dictation.has_just_ended());
        dictation.ended_at = Some(Instant::now());
        assert!(dictation.has_just_ended());
    }

    #[test]
    fn only_the_field_that_the_words_are_for_waits_for_them() {
        let mut dictation = Dictation { meant: Meant::Aside, ..Default::default() };
        dictation.hold(Take::of(&[3000; 16_000]), "More doesn't fit");
        assert_eq!(dictation.blocks_sending(false), None, "a message has nothing to do with it");
        assert_eq!(dictation.blocks_sending(true), Some(FIRST));
        dictation.meant = Meant::Answer("a".into());
        assert_eq!(dictation.blocks_sending(false), Some(FIRST));
        assert_eq!(dictation.blocks_sending(true), None);
    }
}
