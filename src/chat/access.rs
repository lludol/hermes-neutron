//! Lets one chat run commands on this computer, as long as the user wants it to. The user turns this on with
//! the button below the message, or when Hermes asks for it. Both say what it means, and neither allows a
//! command: each one is asked about on its own. The screen is asked about once, and then allowed for a while.

use super::{ChatEvent, ChatView, Loading, card, code};
use crate::{
    ask,
    device::{self, Access, Candidate, Decision},
    gateway::Offer,
    preferences::Preferences,
    theme::{Theme, monitor_icon},
    transcript::{Event, Prompt, PromptKind},
};
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use std::{
    thread,
    time::{Duration, Instant},
};

const TITLE: &str = "Let this chat use your computer?";

/// It is in the dialog of the button, and on the card when Hermes asks.
const WARNING: &str = "Hermes can then ask to run commands here, with all your rights, or to use your screen. \
    You see each command, and it runs only if you allow it. An allowed command is as powerful as one that \
    you type yourself, so only do this if you trust the machine that Hermes runs on.\n\nThis is only for \
    this chat. It ends when you turn it off, close this tab or the app, or lose the connection.";

const SCREEN_WARNING: &str = "Hermes then sees your windows, and clicks and types in them, until the time is \
    over. That is as powerful as you are at the keyboard, also in a terminal. The pictures go to the machine \
    that Hermes runs on, and to the provider of its model, so close what they shouldn't see.\n\nThis is only \
    for this chat. “Your screen” below the message ends it at once.";

const LOST: &str = "This chat can't use your computer any more, since the connection was lost.";
const TOO_OLD: &str = "This chat can't use your computer. Your Hermes is too old for it.";
const UNKNOWN: &str = "This chat can't use your computer, since Hermes didn't get to know it. Turn “Let Hermes \
    ask for this computer” off and on again in the settings.";

/// The user can agree to something that was there for this long. The next question takes the place of the
/// one before, and a double click must not answer both.
const LOOK: Duration = Duration::from_millis(600);

/// How high the box of a command is, and how many lines fit into it.
const BOX: (f32, usize) = (20., 15);
/// The same where the command comes below other text, and is shown again later.
const SMALL_BOX: (f32, usize) = (7.5, 5);

/// What the user is asked because of a request with this id. A chat asks for the access first, and then for
/// the command of the same request.
#[derive(Clone, Debug, PartialEq)]
enum Question {
    Access(String),
    Command(String),
    Screen(String),
}

impl Question {
    fn new(id: &str, has_access: bool, is_screen: bool) -> Self {
        match (has_access, is_screen) {
            (true, true) => Self::Screen(id.to_owned()),
            (true, false) => Self::Command(id.to_owned()),
            (false, _) => Self::Access(id.to_owned()),
        }
    }
}

/// The question that the user sees, and since when.
#[derive(Default)]
pub(super) struct Shown(Option<(Question, Instant)>);

impl Shown {
    fn note(&mut self, question: Option<Question>) {
        if self.0.as_ref().map(|(shown, _)| shown) != question.as_ref() {
            self.0 = question.map(|question| (question, Instant::now()));
        }
    }

    /// Whether a click was meant for this question, and not for what was there before.
    fn is_seen(&self, question: &Question) -> bool {
        self.0.as_ref().is_some_and(|(shown, since)| shown == question && since.elapsed() > LOOK)
    }
}

impl ChatView {
    /// Whether this chat may ask to run commands on this computer.
    pub fn has_computer(&self) -> bool {
        self.access.is_some()
    }

    /// Says for which requests this chat is the right one.
    pub fn candidate(&self, is_open: bool) -> Candidate<'_> {
        // Hermes takes no answers from a chat that couldn't be opened, and doesn't tell it when it gives up.
        let is_followed = !matches!(self.loading, Loading::Failed(_)) || self.subscription.is_some();
        Candidate {
            session: &self.session_id,
            profile: &self.key.profile,
            is_open: is_open && is_followed && self.is_connected(),
            is_loading: self.is_connected() && self.loading == Loading::Busy,
        }
    }

    /// The user turned it on with the button.
    fn start_access(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.as_ref().filter(|_| self.is_live()) else { return };
        match gateway.offer() {
            Offer::Made => self.begin_access(cx),
            Offer::TooOld => self.access_error = Some(TOO_OLD.into()),
            Offer::Missing => self.access_error = Some(UNKNOWN.into()),
        }
        cx.notify();
    }

    /// Only for a click below the warning. What waits is asked about as a command from here on.
    fn begin_access(&mut self, cx: &mut Context<Self>) {
        if self.access.is_none() {
            self.access = Some(Access::new());
            self.access_error = None;
            cx.emit(ChatEvent::Changed);
            cx.notify();
        }
    }

    /// Takes the computer away from the chat, and ends what still runs there for it. Hermes gets to know why
    /// what it still asks for is refused.
    pub fn end_access(&mut self, reason: &str, cx: &mut Context<Self>) {
        let access = self.access.take();
        if let Some(access) = &access {
            access.close();
        }
        let waiting = self.transcript.prompts.extract_if(.., |it| it.is_command()).collect::<Vec<_>>();
        if access.is_none() && waiting.is_empty() {
            return;
        }
        if let Some(gateway) = &self.gateway {
            waiting.iter().for_each(|it| gateway.settle(&it.id, Ok(device::denied(reason))));
        }
        self.changed(Vec::new(), cx);
        cx.emit(ChatEvent::Changed);
    }

    /// The user chose in the settings whether chats can ask for the computer.
    pub fn computer_switched(&mut self, cx: &mut Context<Self>) {
        self.access_error = None;
        if !Preferences::of(cx).offers_computer {
            self.end_access(device::TURNED_OFF, cx);
        }
        cx.notify();
    }

    /// The connection is gone, and with it what the chat was allowed to do.
    pub(super) fn lose_access(&mut self, cx: &mut Context<Self>) {
        if self.has_computer() {
            self.access_error = Some(LOST.into());
        }
        self.end_access(device::NOT_LET, cx);
    }

    /// Handles what Hermes wants from this computer for this chat.
    pub fn serve(&mut self, event: Event, cx: &mut Context<Self>) {
        let (Some(gateway), Some(id)) = (self.gateway.clone(), event.payload["id"].as_str()) else { return };
        match device::decide(self.access.as_ref(), &event.payload) {
            Decision::Answer(answer) => gateway.settle(id, answer),
            Decision::Ask => self.receive(&[event], cx),
            Decision::Run(command) => {
                let (Some(access), id) = (self.access.clone(), id.to_owned()) else { return };
                thread::spawn(move || gateway.settle(&id, access.run(&command)));
            }
        }
    }

    /// Remembers since when the user sees the question about the computer.
    pub(super) fn note_question(&mut self) {
        let question = self.transcript.prompts.first().and_then(|prompt| match prompt.kind {
            PromptKind::Command { is_screen, .. } => {
                Some(Question::new(&prompt.id, self.has_computer(), is_screen))
            }
            _ => None,
        });
        self.shown_question.note(question);
    }

    /// Whether Hermes still waits for an answer. The click may come from a frame that is out of date.
    fn is_asked(&self, id: &str) -> bool {
        self.transcript.prompts.iter().any(|prompt| prompt.id == id)
    }

    /// The user answered Hermes' question for the computer.
    fn answer_access(&mut self, id: &str, is_allowed: bool, cx: &mut Context<Self>) {
        if self.has_computer() || !self.is_asked(id) {
            return;
        }
        if !is_allowed {
            self.end_access(device::NOT_LET, cx);
        } else if self.shown_question.is_seen(&Question::Access(id.to_owned())) {
            self.begin_access(cx);
        }
    }

    fn answer_command(&mut self, id: &str, is_allowed: bool, cx: &mut Context<Self>) {
        let is_seen = self.shown_question.is_seen(&Question::Command(id.to_owned()));
        if !self.is_asked(id) || (is_allowed && !is_seen) {
            return;
        }
        let (Some(access), Some(gateway)) = (&self.access, &self.gateway) else { return };
        gateway.settle(id, Ok(access.answer(is_allowed)));
        self.transcript.settle(id);
        self.changed(Vec::new(), cx);
        cx.emit(ChatEvent::Changed);
    }

    /// The user answered whether Hermes may use the screen for a while.
    fn answer_screen(&mut self, id: &str, is_allowed: bool, cx: &mut Context<Self>) {
        let is_seen = self.shown_question.is_seen(&Question::Screen(id.to_owned()));
        if !self.is_asked(id) || (is_allowed && !is_seen) {
            return;
        }
        let (Some(access), Some(gateway)) = (&self.access, &self.gateway) else { return };
        gateway.settle(id, Ok(access.answer_screen(is_allowed)));
        self.transcript.settle(id);
        self.changed(Vec::new(), cx);
        cx.emit(ChatEvent::Changed);
        if is_allowed {
            // The button shows when it is over.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(device::SCREEN_MINUTES * 60 + 1)).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
    }

    /// Asks the user about a command, or first whether the chat may use the computer at all.
    pub(super) fn command_card(
        &self,
        prompt: &Prompt,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let PromptKind::Command { text, summary, is_screen } = &prompt.kind else { return None };
        let is_screen = *is_screen;
        let text = if text.trim().is_empty() { summary } else { text };
        let has_access = self.has_computer();
        let (height, fitting) = if has_access && !is_screen { BOX } else { SMALL_BOX };
        let lines = text.lines().count();
        let button = |name: &str, is_allowed: bool, cx: &mut Context<Self>| {
            let id = prompt.id.clone();
            Button::new(SharedString::from(format!("{name}-{id}"))).small().on_click(cx.listener(
                move |this, _, _, cx| match (has_access, is_screen) {
                    (true, true) => this.answer_screen(&id, is_allowed, cx),
                    (true, false) => this.answer_command(&id, is_allowed, cx),
                    (false, _) => this.answer_access(&id, is_allowed, cx),
                },
            ))
        };
        let count = self.transcript.prompts.iter().filter(|it| it.is_command()).count();
        let notes = [
            (lines > fitting).then(|| format!("{lines} lines, scroll to see them all")),
            (count > 1).then(|| format!("{} more after this", count - 1)),
        ];
        let notes = notes.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let minutes = format!("Allow for {} minutes", device::SCREEN_MINUTES);
        let [allow, refuse] = match (has_access, is_screen) {
            (true, true) => [button("show", true, cx).label(minutes), button("hide", false, cx)],
            (true, false) => [button("allow", true, cx).label("Allow once"), button("refuse", false, cx)],
            (false, _) => [button("let", true, cx).label("Allow"), button("keep", false, cx)],
        };
        let buttons = div()
            .flex()
            .items_center()
            .gap_2()
            .child(allow.primary())
            .child(refuse.outline().label("Refuse"))
            .child(div().text_xs().text_color(theme.muted).child(notes));
        let (title, about) = match (has_access, is_screen) {
            (true, true) => {
                ("Let Hermes see and use your screen?", Some((SCREEN_WARNING, "It starts with this:")))
            }
            (true, false) => ("Hermes wants to run this on your computer", None),
            (false, true) => {
                (TITLE, Some((WARNING, "Hermes wants to use your screen, and asks again before it does:")))
            }
            (false, false) => {
                (TITLE, Some((WARNING, "Hermes wants to run this first, and asks again before it does:")))
            }
        };
        let command = code("device-command", visible(text), theme, cx).max_h(rems(height));
        Some(
            card(theme.warning)
                .flex()
                .flex_col()
                .gap_3()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .when_some(about, |card, (warning, reason)| card.child(warning).child(reason))
                .child(command)
                .child(buttons)
                .into_any_element(),
        )
    }

    /// Turns the access on and off.
    pub(super) fn access_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Button> {
        if !device::is_supported() || !Preferences::of(cx).offers_computer {
            return None;
        }
        let button = Button::new("computer").small().ghost();
        let (name, about) = match self.access.as_ref().is_some_and(Access::has_screen) {
            true => ("Your screen", "This chat sees and uses your screen. Click to end it."),
            false => {
                ("Your computer", "This chat can ask to run commands on your computer. Click to end it.")
            }
        };
        Some(match self.has_computer() {
            true => button
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(monitor_icon().xsmall())
                        .child(name),
                )
                .tooltip(about)
                .on_click(cx.listener(|this, _, _, cx| this.end_access(device::NOT_LET, cx))),
            false => button
                .icon(monitor_icon())
                .tooltip("Let this chat use your computer")
                .disabled(!self.is_ready())
                .on_click(cx.listener(|this, _, window, cx| this.ask_for_access(window, cx))),
        })
    }

    fn ask_for_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.access_error = None;
        cx.notify();
        let this = cx.weak_entity();
        ask::confirm(TITLE, WARNING, "Allow", window, cx, move |cx| {
            this.update(cx, |this, cx| this.start_access(cx)).ok();
        });
    }
}

/// The text with everything that could hide a part of it, such as letters that change the direction.
fn visible(text: &str) -> String {
    let is_hidden = |letter: char| {
        let is_space = matches!(letter, '\n' | '\t');
        let is_mark = matches!(letter as u32,
            0xad | 0x61c | 0x180e | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xfeff | 0xe0000..=0xe007f);
        (letter.is_control() && !is_space) || is_mark
    };
    let mut shown = String::with_capacity(text.len());
    for letter in text.chars() {
        match is_hidden(letter) {
            true => shown.extend(letter.escape_unicode()),
            false => shown.push(letter),
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_click_answers_one_question() {
        let mut shown = Shown::default();
        let access = Question::new("srq-1", false, false);
        let command = Question::new("srq-1", true, false);
        shown.note(Some(access.clone()));
        assert!(!shown.is_seen(&access), "it has just come");
        let wait = |shown: &mut Shown| shown.0.as_mut().unwrap().1 -= LOOK * 2;
        wait(&mut shown);
        shown.note(Some(access.clone()));
        assert!(shown.is_seen(&access) && !shown.is_seen(&command));
        // The command of the same request takes its place.
        shown.note(Some(command.clone()));
        assert!(!shown.is_seen(&command) && !shown.is_seen(&access));
        wait(&mut shown);
        assert!(shown.is_seen(&command) && !shown.is_seen(&Question::new("srq-2", true, false)));
        assert!(!shown.is_seen(&Question::new("srq-1", true, true)));
        shown.note(None);
        assert!(!shown.is_seen(&command));
    }

    #[test]
    fn commands_hide_nothing() {
        assert_eq!(visible("ls é\n\t-l"), "ls é\n\t-l");
        assert_eq!(visible("ls\u{202e} \r\u{200b}"), "ls\\u{202e} \\u{d}\\u{200b}");
    }
}
