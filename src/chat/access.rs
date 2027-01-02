//! Lets one chat use this computer, as long as the user wants it to. The user turns this on with the button
//! below the message, or when Hermes asks for it. Both say what it means. There is nothing between yes and no:
//! the chat can then run commands and use the screen without another question, and a line above the message
//! says so until it ends.

use super::{
    ChatEvent, ChatView, Loading,
    cards::{Asking, card_button, card_buttons, card_id, card_title},
    code,
};
use crate::{
    ask,
    device::{self, Access, Candidate, Decision},
    gateway::{Gateway, Offer, Refusal},
    ids::RequestId,
    preferences::Preferences,
    theme::{Theme, icon_slot, monitor_icon, title_tooltip},
    transcript::{Event, Phase, Prompt, PromptKind},
};
use gpui::{AnyElement, Context, Div, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use std::{sync::Arc, thread};

const TITLE: &str = "Let this chat use your computer?";

/// It is in the dialog of the button, and on the card when Hermes asks.
const WARNING: &str = "Hermes can then run commands here with all your rights, see your windows, and click and \
    type in them. This app doesn't ask you again. Hermes itself only asks about commands that it finds \
    dangerous, and about none if its approvals are off. What it sees goes to the machine that it runs on, and \
    to the provider of its model, so only do this if you trust them.\n\nOnly this chat gets this, and keeps it after a \
    lost connection without asking again. It ends when you click “End access”, close this tab or the app, turn \
    it off in the settings, archive or delete the chat, or remove its machine.";

const CLOSED: &str = "This chat can't use your computer any more, since Hermes can't open it.";
/// The machine of the chat has another address or login now, and so may be another one.
pub const MOVED: &str =
    "This chat can't use your computer any more, since you changed the address or the login of its machine.";
const TOO_OLD: &str = "This chat can't use your computer. Your Hermes is too old for it.";
const UNKNOWN: &str = "This chat can't use your computer, since Hermes didn't get to know it. Turn “Let Hermes \
    ask for this computer” off and on again in the settings.";

/// How many lines a command has before the card counts them.
const FEW_LINES: usize = 5;

impl ChatView {
    /// Whether this chat may run commands on this computer and use its screen.
    pub fn has_computer(&self) -> bool {
        self.access.is_some()
    }

    /// Whether something would be lost if the chat lost the access to this computer now.
    pub fn is_using_computer(&self) -> bool {
        let is_turn_on = self.transcript.lost.is_none() && self.transcript.phase != Phase::Idle;
        let is_busy = is_turn_on || self.background.may_work();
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

    /// Ends the access without the user, who gets to know why.
    pub fn lose_access(&mut self, why: &'static str, cx: &mut Context<Self>) {
        if self.has_computer() {
            self.access_error = Some(why.into());
        }
        self.end_access(device::NOT_LET, cx);
    }

    /// The connection is gone. The access stays, and so does what runs, but Hermes never asks again what it asked
    /// over that connection. So its cards go, or a late click on one would give the access for nothing.
    pub(super) fn pause_access(&mut self, cx: &mut Context<Self>) {
        if let Some(access) = &self.access {
            access.forget_grants();
        }
        if self.transcript.forget_commands() {
            self.changed(Vec::new(), cx);
            cx.emit(ChatEvent::Changed);
        }
    }

    /// There is a new connection, which may lead to a Hermes that can't use the computer. If it only doesn't know
    /// it, that can still come.
    pub(super) fn resume_access(&mut self, gateway: &Gateway, cx: &mut Context<Self>) {
        if gateway.offer() == Offer::TooOld {
            self.lose_access(TOO_OLD, cx);
        }
    }

    /// Hermes couldn't open the chat. The access stays if that can still work later.
    pub(super) fn failed_to_open(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        if error.downcast_ref::<Refusal>().is_some_and(Refusal::is_final) {
            self.lose_access(CLOSED, cx);
        }
    }

    /// Whether what the chat wants from the computer can come here now.
    fn is_reachable(&self) -> bool {
        self.is_connected() && (self.subscription.is_some() || self.loading == Loading::Done)
    }

    /// Handles what Hermes wants from this computer for this chat.
    pub fn serve(&mut self, event: Event, cx: &mut Context<Self>) {
        let id = event.payload["id"].as_str().map(RequestId::new);
        let (Some(gateway), Some(id)) = (self.gateway.clone(), id) else { return };
        match device::decide(self.access.as_ref(), &event.payload) {
            Decision::Answer(answer) => gateway.settle(&id, answer),
            Decision::Ask => self.receive(&[event], cx),
            Decision::Run(command) => {
                let Some(access) = self.access.clone() else { return };
                // The command can go on for longer than the connection. The answer is only for this one, and must
                // not keep it open.
                let gateway = Arc::downgrade(&gateway);
                thread::spawn(move || {
                    let answer = access.run(&command);
                    gateway.upgrade().inspect(|gateway| gateway.settle(&id, answer));
                });
            }
        }
    }

    /// Whether Hermes still waits for an answer. The click may come from a frame that is out of date.
    pub fn is_asked(&self, id: &RequestId) -> bool {
        self.transcript.prompts.iter().any(|prompt| prompt.id == *id)
    }

    /// The user answered Hermes' question for the computer.
    fn answer_access(&mut self, id: &RequestId, is_allowed: bool, cx: &mut Context<Self>) {
        if self.has_computer() || !self.is_asked(id) {
            return;
        }
        match is_allowed {
            true => self.begin_access(cx),
            false => self.end_access(device::NOT_LET, cx),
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
        let lines = text.lines().count();
        let button = |name: &str, label: &'static str, is_allowed: bool, cx: &mut Context<Self>| {
            let id = prompt.id.clone();
            card_button(SharedString::from(format!("{name}-{id}")), label)
                .on_click(cx.listener(move |this, _, _, cx| this.answer_access(&id, is_allowed, cx)))
        };
        let count = self.transcript.prompts.iter().filter(|it| it.is_command()).count();
        let notes = [
            (lines > FEW_LINES).then(|| format!("{lines} lines")),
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
        let command = code("device-command", visible(text), theme, cx);
        let content = div().child(WARNING).child(first).child(command);
        let asking = Asking {
            id: card_id(prompt),
            color: theme.warning,
            title: card_title(TITLE),
            content: Some(content),
            // The warning alone can be high, and is seen without scrolling where there is space.
            most: rems(30.),
            answers: Some(buttons),
        };
        Some(asking.draw(window, cx))
    }

    /// Asks for the access. While the chat has it, `access_line` is there instead.
    pub(super) fn access_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        if self.has_computer() || !device::is_supported() || !Preferences::of(cx).offers_computer {
            return None;
        }
        let button = Button::new("computer").small().ghost().flex_none().icon(monitor_icon());
        Some(
            button
                .tooltip("Let this chat use your computer")
                .disabled(!self.is_at_rest())
                .on_click(cx.listener(|this, _, window, cx| this.ask_for_access(window, cx))),
        )
    }

    /// Says that the chat can use the computer, for as long as it has the access, and ends it.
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
        let (text, more) = match self.is_reachable() {
            true => ("Can control your computer", ""),
            false => {
                ("Connection lost. The access goes on when it is back.", "\nWhat runs here goes on too.")
            }
        };
        let whole = SharedString::from(format!("{text}{more}"));
        // In a narrow tile, only the icon may have space.
        let text = div()
            .id("access")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .tooltip(title_tooltip(whole))
            .child(icon_slot().child(monitor_icon().xsmall()))
            .child(div().flex_1().min_w_0().truncate().child(text));
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .text_xs()
                .text_color(theme.warning)
                .child(text)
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
    fn commands_hide_nothing() {
        assert_eq!(visible("ls é\n\t-l"), "ls é\n\t-l");
        assert_eq!(visible("ls\u{202e} \r\u{200b}"), "ls\\u{202e} \\u{d}\\u{200b}");
    }
}
