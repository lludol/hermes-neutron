//! Lets one chat run commands on this computer, as long as the user wants it to. The chat has a connection of
//! its own then, since Hermes offers the computer to every chat of the connection that tells of it.

use super::{ChatEvent, ChatView, card, code};
use crate::{
    api::Session,
    ask,
    device::{self, Computer, Decision},
    gateway::{self, Gateway},
    theme::{Theme, loader, monitor_icon},
    transcript::{Event, Prompt, PromptKind, REQUEST},
};
use anyhow::{Result, bail};
use async_channel::Receiver;
use gpui::{AnyElement, Context, FontWeight, SharedString, Task, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const WARNING: &str = "Hermes can then ask to run commands here, with all your rights. You see each command, \
    and it runs only if you allow it. An allowed command is as powerful as one that you type yourself, so \
    only do this if you trust the machine that Hermes runs on.\n\nOther chats can't do it. It ends when you \
    turn it off, close this tab or the app, or lose the connection.";

const LOST: &str = "This chat can't use your computer any more, since the connection was lost.";

/// A command can be allowed when it was there for this long. The next one takes the place of the one before,
/// and a double click must not allow both.
const LOOK: Duration = Duration::from_millis(600);

/// Commands with more lines don't fit in their box.
const LONG: usize = 15;

pub(super) enum Access {
    /// The connection is being made.
    Starting(#[expect(dead_code, reason = "dropping it stops the start")] Task<()>),
    On {
        computer: Computer,
        /// What the other chats use, and this one again after this.
        shared: Arc<Gateway>,
        _events: Task<()>,
    },
}

impl ChatView {
    /// Whether this chat may ask to run commands on this computer.
    pub fn has_computer(&self) -> bool {
        matches!(self.access, Some(Access::On { .. }))
    }

    fn start_access(&mut self, cx: &mut Context<Self>) {
        let (None, Some(session)) = (&self.access, self.session.clone()) else { return };
        if !self.is_live() {
            return;
        }
        self.access_error = None;
        let computer = Computer::new();
        let starting = cx.spawn(async move |this, cx| {
            let result = connect(session, &computer, cx).await;
            this.update(cx, |this, cx| {
                this.access = None;
                match result {
                    Ok((gateway, events)) => this.begin_access(computer, gateway, events, cx),
                    Err(error) => {
                        let error = format!("This chat can't use your computer. {error:#}");
                        this.access_error = Some(error.into());
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.access = Some(Access::Starting(starting));
        cx.notify();
    }

    fn begin_access(
        &mut self,
        computer: Computer,
        gateway: Arc<Gateway>,
        events: Receiver<Event>,
        cx: &mut Context<Self>,
    ) {
        let Some(shared) = self.gateway.replace(gateway) else {
            // It was lost meanwhile.
            self.gateway = None;
            return;
        };
        let events = cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let mut batch = vec![event];
                while let Ok(event) = events.try_recv() {
                    batch.push(event);
                }
                let follow = |this: &mut Self, cx: &mut Context<Self>| {
                    this.follow(&batch, cx);
                    cx.emit(ChatEvent::Changed);
                };
                if this.update(cx, follow).is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                this.end_access(cx);
                this.access_error = Some(LOST.into());
                this.open(cx);
            })
            .ok();
        });
        self.access = Some(Access::On { computer, shared, _events: events });
        // The chat's events come over the new connection from here on.
        self.open(cx);
        cx.emit(ChatEvent::Changed);
    }

    /// Takes the computer away from the chat, and ends what still runs there for it.
    pub fn end_access(&mut self, cx: &mut Context<Self>) {
        let Some(Access::On { computer, shared, _events }) = self.access.take() else { return };
        computer.close();
        let commands = self.transcript.prompts.extract_if(.., |it| it.is_command()).collect::<Vec<_>>();
        if let Some(gateway) = self.gateway.replace(shared) {
            for command in commands {
                gateway.settle(&command.id, Ok(computer.answer(false)));
            }
            gateway.tell("client.capabilities", json!({"device": computer.farewell()}));
        }
        cx.emit(ChatEvent::Changed);
        cx.notify();
    }

    /// The shared connection is gone, and with it what the chat was allowed to do.
    pub(super) fn lose_access(&mut self, cx: &mut Context<Self>) {
        if self.has_computer() {
            self.access_error = Some(LOST.into());
        }
        self.end_access(cx);
        self.access = None;
    }

    /// Handles what Hermes wants from this computer. The other events are left.
    pub(super) fn serve(&mut self, events: &[Event]) -> Vec<Event> {
        let mut others = Vec::new();
        for event in events {
            let method = event.payload["method"].as_str().unwrap_or_default();
            if event.kind != REQUEST || !method.starts_with("device.") {
                others.push(event.clone());
                continue;
            }
            let (Some(gateway), Some(id)) = (self.gateway.clone(), event.payload["id"].as_str()) else {
                continue;
            };
            let Some(Access::On { computer, .. }) = &self.access else {
                gateway.settle(id, Err(device::Refusal::NotAllowed));
                continue;
            };
            match computer.decide(&event.payload, &self.session_id) {
                Decision::Answer(answer) => gateway.settle(id, answer),
                Decision::Ask => others.push(event.clone()),
                Decision::Run(command) => {
                    let (computer, id) = (computer.clone(), id.to_owned());
                    thread::spawn(move || gateway.settle(&id, computer.run(&command)));
                }
            }
        }
        others
    }

    /// Remembers since when the user sees the command that is asked about.
    pub(super) fn note_command(&mut self) {
        let first = self.transcript.prompts.first().filter(|prompt| prompt.is_command());
        let is_known = first.map(|it| &it.id) == self.shown_command.as_ref().map(|(id, _)| id);
        if !is_known {
            self.shown_command = first.map(|prompt| (prompt.id.clone(), Instant::now()));
        }
    }

    fn answer_command(&mut self, id: &str, is_allowed: bool, cx: &mut Context<Self>) {
        let is_seen = |(shown, since): &(String, Instant)| shown == id && since.elapsed() > LOOK;
        if is_allowed && !self.shown_command.as_ref().is_some_and(is_seen) {
            // The click was meant for what was there before.
            return;
        }
        let (Some(Access::On { computer, .. }), Some(gateway)) = (&self.access, &self.gateway) else {
            return;
        };
        gateway.settle(id, Ok(computer.answer(is_allowed)));
        self.transcript.settle(id);
        self.changed(Vec::new(), cx);
        cx.emit(ChatEvent::Changed);
    }

    /// Asks the user about a command.
    pub(super) fn command_card(
        &self,
        prompt: &Prompt,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let PromptKind::Command { text, summary } = &prompt.kind else { return None };
        let text = if text.trim().is_empty() { summary } else { text };
        let lines = text.lines().count();
        let button = |name: &str, is_allowed: bool, cx: &mut Context<Self>| {
            let id = prompt.id.clone();
            Button::new(SharedString::from(format!("{name}-{id}")))
                .small()
                .on_click(cx.listener(move |this, _, _, cx| this.answer_command(&id, is_allowed, cx)))
        };
        let count = self.transcript.prompts.iter().filter(|it| it.is_command()).count();
        let notes = [
            (lines > LONG).then(|| format!("{lines} lines, scroll to see them all")),
            (count > 1).then(|| format!("{} more after this", count - 1)),
        ];
        let notes = notes.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let buttons = div()
            .flex()
            .items_center()
            .gap_2()
            .child(button("allow", true, cx).primary().label("Allow once"))
            .child(button("refuse", false, cx).outline().label("Refuse"))
            .child(div().text_xs().text_color(theme.muted).child(notes));
        let title = "Hermes wants to run this on your computer";
        Some(
            card(theme.warning)
                .flex()
                .flex_col()
                .gap_3()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(code("device-command", visible(text), theme, cx).max_h(rems(20.)))
                .child(buttons)
                .into_any_element(),
        )
    }

    /// Turns the access on and off.
    pub(super) fn access_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Button> {
        if !device::is_supported() {
            return None;
        }
        let button = Button::new("computer").small().ghost();
        Some(match &self.access {
            Some(Access::Starting(_)) => button.disabled(true).child(loader(12., theme.accent)),
            Some(Access::On { .. }) => button
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(monitor_icon().xsmall())
                        .child("Your computer"),
                )
                .tooltip("This chat can ask to run commands on your computer. Click to end it.")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.end_access(cx);
                    this.open(cx);
                })),
            None => button
                .icon(monitor_icon())
                .tooltip("Let this chat use your computer")
                .disabled(!self.is_ready())
                .on_click(cx.listener(|_, _, window, cx| Self::ask_for_access(window, cx))),
        })
    }

    fn ask_for_access(window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        ask::confirm("Let this chat use your computer?", WARNING, "Allow", window, cx, move |cx| {
            this.update(cx, |this, cx| this.start_access(cx)).ok();
        });
    }
}

/// Makes a connection that tells Hermes about this computer.
async fn connect(
    session: Session,
    computer: &Computer,
    cx: &gpui::AsyncApp,
) -> Result<(Arc<Gateway>, Receiver<Event>)> {
    let description = computer.description()?;
    let connecting = cx.background_spawn(async move {
        let url = session.run(|client| client.socket_url())?;
        gateway::connect(&url).await
    });
    let (gateway, events, driver) = connecting.await?;
    cx.background_spawn(driver).detach();
    let answer = gateway.call("client.capabilities", json!({"server_requests": false})).await?;
    if answer["device_bridge"] != Value::Bool(true) {
        bail!("Your Hermes is too old for it.");
    }
    gateway.call("client.capabilities", json!({"device": description})).await?;
    Ok((gateway, events))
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
    use super::visible;

    #[test]
    fn commands_hide_nothing() {
        assert_eq!(visible("ls é\n\t-l"), "ls é\n\t-l");
        assert_eq!(visible("ls\u{202e} \r\u{200b}"), "ls\\u{202e} \\u{d}\\u{200b}");
    }
}
