//! Lets one chat use this computer, as long as the user wants it to. The user turns this on with the button
//! below the message, or when Hermes asks for it. Both say what it means. There is nothing between yes and no:
//! the chat can then run commands and use the screen without another question, and a line above the message
//! says so until it ends.

use super::{
    ChatEvent, ChatView, Loading, Status,
    cards::{card_button, card_buttons, low_card, scroll_area},
    code,
};
use crate::{
    ask,
    device::{self, Access, Candidate, Decision},
    gateway::Offer,
    preferences::Preferences,
    theme::{Theme, icon_slot, monitor_icon},
    transcript::{Event, Phase, Prompt, PromptKind},
};
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, Window, div, prelude::*, rems};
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
const WARNING: &str = "Hermes can then run commands here with all your rights, see your windows, and click and \
    type in them. This app doesn't ask you again. Hermes itself only asks about commands that it finds \
    dangerous, and about none if its approvals are off. What it sees goes to the machine that it runs on, and \
    to the provider of its model, so only do this if you trust them.\n\nThis is only for this chat. It ends \
    when you turn it off, close this tab or the app, or lose the connection.";

const LOST: &str = "This chat can't use your computer any more, since the connection was lost.";
const TOO_OLD: &str = "This chat can't use your computer. Your Hermes is too old for it.";
const UNKNOWN: &str = "This chat can't use your computer, since Hermes didn't get to know it. Turn “Let Hermes \
    ask for this computer” off and on again in the settings.";

/// The user can agree to something that was there for this long. This question may take the place of another
/// one, and a double click must not answer both.
pub(super) const LOOK: Duration = Duration::from_millis(600);

/// How high the box of a command is, and how many lines fit into it.
const BOX: (f32, usize) = (7.5, 5);

/// The request that the user is asked about, and since when.
#[derive(Default)]
pub struct Shown(Option<(String, Instant)>);

impl Shown {
    pub fn note(&mut self, request: Option<String>) {
        if self.0.as_ref().map(|(shown, _)| shown) != request.as_ref() {
            self.0 = request.map(|request| (request, Instant::now()));
        }
    }

    /// Whether a click was meant for this request, and not for what was there before.
    pub fn is_seen(&self, request: &str) -> bool {
        self.0.as_ref().is_some_and(|(shown, since)| shown == request && since.elapsed() > LOOK)
    }
}

impl ChatView {
    /// Whether this chat may run commands on this computer and use its screen.
    pub fn has_computer(&self) -> bool {
        self.access.is_some()
    }

    /// Whether something would be lost if the chat lost the access to this computer now.
    pub fn is_using_computer(&self) -> bool {
        let is_turn_on = self.transcript.lost.is_none() && self.transcript.phase != Phase::Idle;
        let is_busy = is_turn_on || self.background.status() != Status::Idle;
        // It looks at the processes last, since that takes longest.
        self.access.as_ref().is_some_and(|access| is_busy || access.is_running())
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

    /// Only for a click below the warning. What waits is allowed with it.
    fn begin_access(&mut self, cx: &mut Context<Self>) {
        if self.access.is_some() {
            return;
        }
        let access = self.access.insert(Access::new());
        for prompt in self.transcript.prompts.extract_if(.., |it| it.is_command()) {
            if let (PromptKind::Command { is_screen, .. }, Some(gateway)) = (prompt.kind, &self.gateway) {
                gateway.settle(&prompt.id, Ok(access.allow(is_screen)));
            }
        }
        self.access_error = None;
        self.changed(Vec::new(), cx);
        cx.emit(ChatEvent::Changed);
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

    /// Remembers since when the user sees a question that a click can agree to.
    pub(super) fn note_question(&mut self) {
        let question = self.transcript.prompts.first().and_then(|prompt| match prompt.kind {
            PromptKind::Secret(_) => None,
            _ => Some(prompt.id.clone()),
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
        } else if self.shown_question.is_seen(id) {
            self.begin_access(cx);
        }
    }

    /// Asks the user whether the chat may use the computer, and shows what Hermes wants to do first.
    pub(super) fn command_card(
        &self,
        prompt: &Prompt,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let PromptKind::Command { text, summary, is_screen } = &prompt.kind else { return None };
        let text = if text.trim().is_empty() { summary } else { text };
        let (height, fitting) = BOX;
        let lines = text.lines().count();
        let button = |name: &str, label: &'static str, is_allowed: bool, cx: &mut Context<Self>| {
            let id = prompt.id.clone();
            card_button(SharedString::from(format!("{name}-{id}")), label)
                .on_click(cx.listener(move |this, _, _, cx| this.answer_access(&id, is_allowed, cx)))
        };
        let count = self.transcript.prompts.iter().filter(|it| it.is_command()).count();
        let notes = [
            (lines > fitting).then(|| format!("{lines} lines, scroll to see them all")),
            (count > 1).then(|| format!("{} more waiting", count - 1)),
        ];
        let notes = notes.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let buttons = card_buttons()
            .child(button("let", "Allow", true, cx).primary())
            .child(button("keep", "Refuse", false, cx).outline())
            .child(div().max_w_full().text_xs().text_color(theme.muted).child(notes));
        let first = match is_screen {
            true => "Hermes wants to use your screen, and starts with this:",
            false => "Hermes wants to run this first:",
        };
        let command = code("device-command", visible(text), theme, cx).max_h(rems(height));
        // The warning gives way first in a low tile, so that the command and the buttons stay in view.
        let warning = scroll_area("access-warning".into(), WARNING, window, cx).max_h(rems(40.));
        let content = div()
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(TITLE))
            .child(warning)
            .child(first)
            .child(command.flex_none())
            .child(buttons);
        Some(low_card("access-card".into(), theme.warning, content, window, cx).into_any_element())
    }

    /// Asks for the access. While the chat has it, `access_line` is there instead.
    pub(super) fn access_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        if self.has_computer() || !device::is_supported() || !Preferences::of(cx).offers_computer {
            return None;
        }
        let button = Button::new("computer").small().ghost().icon(monitor_icon());
        Some(
            button
                .tooltip("Let this chat use your computer")
                .disabled(!self.is_ready())
                .on_click(cx.listener(|this, _, window, cx| this.ask_for_access(window, cx))),
        )
    }

    /// Says that the chat can use the computer, for as long as it can, and ends it.
    pub(super) fn access_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if !self.has_computer() {
            return None;
        }
        let end = Button::new("end-access")
            .outline()
            .xsmall()
            .label("End access")
            .tooltip("Take your computer away from this chat, and end what it runs there")
            .on_click(cx.listener(|this, _, _, cx| this.end_access(device::NOT_LET, cx)));
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .text_xs()
                .text_color(theme.warning)
                .child(icon_slot().child(monitor_icon().xsmall()))
                .child(div().flex_1().min_w_0().truncate().child("Can control your computer"))
                .child(end),
        )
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

/// Whether nobody can see a letter, or it changes how the others are seen.
pub fn is_hidden(letter: char) -> bool {
    let is_space = matches!(letter, '\n' | '\t');
    let is_mark = matches!(letter as u32,
        0xad | 0x61c | 0x180e | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xfeff | 0xe0000..=0xe007f);
    (letter.is_control() && !is_space) || is_mark
}

/// The text with everything that could hide a part of it, such as letters that change the direction.
pub fn visible(text: &str) -> String {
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
        let note = |shown: &mut Shown, id: &str| shown.note(Some(id.to_owned()));
        note(&mut shown, "srq-1");
        assert!(!shown.is_seen("srq-1"), "it has just come");
        shown.0.as_mut().unwrap().1 -= LOOK * 2;
        note(&mut shown, "srq-1");
        assert!(shown.is_seen("srq-1") && !shown.is_seen("srq-2"));
        // The next one takes its place.
        note(&mut shown, "srq-2");
        assert!(!shown.is_seen("srq-1") && !shown.is_seen("srq-2"));
        shown.note(None);
        assert!(!shown.is_seen("srq-2"));
    }

    #[test]
    fn commands_hide_nothing() {
        assert_eq!(visible("ls é\n\t-l"), "ls é\n\t-l");
        assert_eq!(visible("ls\u{202e} \r\u{200b}"), "ls\\u{202e} \\u{d}\\u{200b}");
    }
}
