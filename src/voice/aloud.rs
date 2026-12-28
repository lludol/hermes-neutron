//! Reads an answer aloud, for a click on the button below it. One voice speaks at a time in the whole app.
//!
//! Hermes makes the sound piece by piece, and is asked for the next one only while the one before it is played. So the
//! voice starts soon, and little is made in vain if the user stops it, since it can cost money.

use super::{
    Failure, Holder, Offer, Service, Speaks, Voice,
    dictate::{Dictates, Dictation},
    play::Player,
    say, words,
};
use crate::{
    aside::About,
    preferences::Preferences,
    theme::{Theme, icon_slot, loader, stop_icon, title_tooltip, voice_icon},
};
use gpui::{Context, Div, SharedString, Task, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use std::time::Duration;

/// How often the app looks whether a sound is over.
const LOOK: Duration = Duration::from_millis(40);

const ONLY_CODE: &str = "There is nothing to read aloud in this answer.";
const NOT_PLAYED: &str = "The sound can't be played. Look in the sound settings of your computer.";

/// All that is spoken in a chat or a group, by the user or to them.
#[derive(Default)]
pub struct Speech {
    pub offer: Offer,
    pub dictation: Dictation,
    reading: Option<Reading>,
    /// Why the voice stopped.
    pub error: Option<SharedString>,
}

/// An answer that is read aloud. Without this, the voice stops.
struct Reading {
    /// The key of its entry.
    key: u64,
    /// The first sound is there.
    is_heard: bool,
    _task: Task<()>,
}

/// Reading aloud in a chat or a group.
pub trait ReadsAloud: Speaks {
    /// Asks what Hermes can do for the profile, unless that is known.
    fn ask_offer(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.voice_session() {
            Voice::load(session, self.voice_key(), cx);
        }
        self.follow_offer(cx);
    }

    fn follow_offer(&mut self, cx: &mut Context<Self>) {
        let offer = Voice::offer(&self.voice_key(), cx);
        if offer != self.speech().offer {
            self.speech_mut().offer = offer;
            self.answers_changed(cx);
        }
    }

    fn is_reading_aloud(&self) -> bool {
        self.speech().reading.is_some()
    }

    /// Takes the microphone and the voice away from everybody. What was said stays where it was said.
    fn quiet(&mut self, cx: &mut Context<Self>) {
        let (this, others) = (cx.entity_id(), [Voice::listen(Holder::of(cx), cx), Voice::speak(None, cx)]);
        for other in others.into_iter().flatten().filter(|other| other.id != this) {
            (other.quiet)(cx);
        }
        self.fall_silent(cx);
    }

    fn fall_silent(&mut self, cx: &mut Context<Self>) {
        self.stop_listening("Not written down yet", cx);
        self.stop_reading(cx);
    }

    fn stop_reading(&mut self, cx: &mut Context<Self>) {
        if self.speech_mut().reading.take().is_some() {
            self.voice_changed(cx);
        }
    }

    /// Only for a click.
    fn read_aloud(&mut self, key: u64, cx: &mut Context<Self>) {
        let (Some(session), Some(text)) = (self.voice_session().cloned(), self.answer_in(key)) else {
            return;
        };
        let pieces = words::pieces(&words::spoken(text));
        self.quiet(cx);
        self.speech_mut().error = pieces.is_empty().then(|| ONLY_CODE.into());
        if pieces.is_empty() {
            return cx.notify();
        }
        Voice::speak(Some(Holder::of(cx)), cx);
        let (_, profile) = self.voice_key();
        let task = cx.spawn(async move |this, cx| {
            let ask = |text: String| {
                let profile = profile.clone();
                session.aside(About::Speech, move |session| say(session, &profile, &text))
            };
            let mut pieces = pieces.into_iter();
            let mut next = pieces.next().map(ask);
            let mut error = None;
            while let Some(sound) = next.take() {
                let sound = match sound.await {
                    Ok(Ok(sound)) => sound,
                    Ok(Err(Failure { why, .. })) => {
                        error = Some(format!("Hermes can't read this aloud. {why}").into());
                        break;
                    }
                    Err(_) => break,
                };
                let player = cx.background_spawn(async move { Player::start(&sound) });
                let player = match player.await {
                    Ok(player) => player,
                    Err(why) => {
                        error = Some(why.to_string().into());
                        break;
                    }
                };
                next = pieces.next().map(ask);
                this.update(cx, |this, cx| this.sound_began(cx)).ok();
                let is_played = loop {
                    match player.result() {
                        Some(is_played) => break is_played,
                        None => cx.background_executor().timer(LOOK).await,
                    }
                };
                if !is_played {
                    error = Some(NOT_PLAYED.into());
                    break;
                }
            }
            this.update(cx, |this, cx| {
                this.speech_mut().error = error;
                this.stop_reading(cx);
            })
            .ok();
        });
        self.speech_mut().reading = Some(Reading { key, is_heard: false, _task: task });
        self.voice_changed(cx);
    }

    fn sound_began(&mut self, cx: &mut Context<Self>) {
        if let Some(reading) = self.speech_mut().reading.as_mut().filter(|it| !it.is_heard) {
            reading.is_heard = true;
            cx.notify();
        }
    }

    /// The place below an answer, with the button that is there under the pointer. It is missing unless the user wants
    /// the button. With it, the place is always there, or the messages would move. An answer that is still being written
    /// has no button.
    fn aloud_row(&self, key: u64, cx: &mut Context<Self>) -> Option<Div> {
        if !Preferences::of(cx).offers_reading_aloud {
            return None;
        }
        let service = self.speech().offer.speaks.as_ref()?;
        let row = div().flex().items_center().h(rems(1.25));
        if self.is_unfinished(key) {
            return Some(row);
        }
        let is_read = self.speech().reading.as_ref().is_some_and(|reading| reading.key == key);
        let button = Button::new(("aloud", key)).ghost().xsmall();
        let button = match is_read {
            true => button
                .icon(stop_icon())
                .label("Stop")
                .tooltip("Stop reading aloud")
                .on_click(cx.listener(|this, _, _, cx| this.stop_reading(cx))),
            false => button
                .icon(voice_icon())
                .tooltip(format!("Read aloud, {}", service.reads(self.voice_machine(cx).as_ref()).0))
                .disabled(self.voice_session().is_none())
                .on_click(cx.listener(move |this, _, _, cx| this.read_aloud(key, cx))),
        };
        let button = div().child(button);
        let button =
            if is_read { button } else { button.invisible().group_hover("answer", |style| style.visible()) };
        Some(row.child(button))
    }

    /// Says that an answer is read aloud, also if it isn't in view, and stops it.
    fn aloud_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let reading = self.speech().reading.as_ref()?;
        let service = self.speech().offer.speaks.as_ref().unwrap_or(&Service::Other);
        let (who, about) = service.reads(self.voice_machine(cx).as_ref());
        let stop = Button::new("stop-aloud").outline().xsmall().flex_none().label("Stop");
        let stop = stop.on_click(cx.listener(|this, _, _, cx| this.stop_reading(cx)));
        let icon = match reading.is_heard {
            true => voice_icon().xsmall().text_color(theme.accent).into_any_element(),
            false => loader(12., theme.accent).into_any_element(),
        };
        let text = div()
            .id("aloud")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .tooltip(title_tooltip(about))
            .child(icon_slot().child(icon))
            .child(div().flex_1().min_w_0().truncate().child(format!("Reading aloud · {who}")));
        let line = div().flex().items_center().gap_2().px_2().text_xs().text_color(theme.muted);
        Some(line.child(text).child(stop))
    }

    /// The lines about the microphone and the voice. They are there in any tile.
    fn voice_lines(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        [self.dictation_line(theme, cx), self.aloud_line(theme, cx)].into_iter().flatten().collect()
    }
}

impl<T: Speaks> ReadsAloud for T {}
