//! The messages that wait for the running turn to end: their list, and to cancel one or to push it into the turn. How one
//! is changed is in `waiting`.

use super::{
    ChatView,
    cards::{rows_height, rows_width, scrolling_rows},
    guard::{Look, guard},
    reply::quote_line,
};
use crate::{
    gateway::Refusal,
    ids::AdmissionId,
    refs,
    theme::{Theme, icon_slot, loader, push_icon},
    transcript::{Item, Phase, Queued},
};
use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, Pixels, Rems, SharedString, Stateful, Window, div,
    prelude::*, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    tooltip::Tooltip,
};
use serde_json::json;
use std::time::Duration;

/// A message in the queue can be opened if it has more characters than surely fit in its two lines.
const SHORT_QUEUED: usize = 80;

/// In a narrower queue, the buttons take only the space that they need.
const WIDE_QUEUE: Rems = rems(24.);

/// How high the messages of the queue can get before they scroll.
const MOST_QUEUE: Rems = rems(13.75);

/// What the queue has around its messages: its title, the space and the line.
const AROUND_QUEUE: Rems = rems(2.125);

/// How long the app says that a message couldn't be pushed.
const PUSH_NOTE: Duration = Duration::from_secs(6);

const STAYS_QUEUED: &str = "Must wait its turn";

/// Why a message that waits didn't get into the running turn.
#[derive(Debug, PartialEq)]
enum PushFailure {
    /// The turn can't take it, so it waits as before.
    Waits,
    Started,
    /// Hermes did nothing for another reason.
    Refused,
    /// Hermes may have done it.
    Unsure,
}

impl PushFailure {
    fn of(error: &anyhow::Error) -> Self {
        match error.downcast_ref::<Refusal>() {
            Some(refusal) if refusal.is_sure() => match refusal.message.as_str() {
                "steer_unavailable" | "session_idle" => Self::Waits,
                "admission_started" => Self::Started,
                _ => Self::Refused,
            },
            _ => Self::Unsure,
        }
    }
}

impl ChatView {
    /// Takes a message out of the queue. If its turn started meanwhile, Hermes stops it.
    fn cancel_queued(&mut self, id: AdmissionId, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone().filter(|_| !self.pushing.contains(&id)) else { return };
        self.cancelling.insert(id.clone());
        self.queue_error = None;
        cx.notify();
        let params = self.params(json!({"admission_id": id}));
        cx.spawn(async move |this, cx| {
            let result = gateway.call("prompt.cancel", params).await;
            this.update(cx, |this, cx| {
                this.cancelling.remove(&id);
                match result {
                    Ok(_) => {
                        let changes = this.transcript.cancelled(&id);
                        this.changed(changes, cx);
                    }
                    Err(error) => {
                        this.queue_error =
                            Some(format!("Couldn't confirm that the message was cancelled. {error}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The message with the arrow, also if it can't be pushed. The others wait until it is their turn.
    fn next_to_push(&self) -> Option<&Queued> {
        let is_running = self.transcript.phase == Phase::Working && !self.is_stopping;
        self.transcript.top(&self.pushing).filter(|it| is_running && it.has_controls)
    }

    fn is_pushing(&self, message: &Queued) -> bool {
        message.is_pushed || message.id.as_ref().is_some_and(|id| self.pushing.contains(id))
    }

    /// Hands a message in the queue to the running turn, which goes on. What became of it comes with the queue.
    fn push_queued(&mut self, id: AdmissionId, cx: &mut Context<Self>) {
        let message = self.next_to_push().filter(|it| it.id.as_ref() == Some(&id));
        let can_push = message.is_some_and(|it| it.can_push) && !self.cancelling.contains(&id);
        let Some(gateway) = self.gateway.clone().filter(|_| can_push) else { return };
        if !self.pushing.insert(id.clone()) {
            return;
        }
        self.queue_error = None;
        self.push_note = None;
        cx.notify();
        let params = self.params(json!({"admission_id": id}));
        cx.spawn(async move |this, cx| {
            let result = gateway.call("prompt.steer_queued", params).await;
            this.update(cx, |this, cx| {
                this.pushing.remove(&id);
                if let Err(error) = result {
                    this.push_failed(&id, &error, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn push_failed(&mut self, id: &AdmissionId, error: &anyhow::Error, cx: &mut Context<Self>) {
        match PushFailure::of(error) {
            PushFailure::Waits => self.note_push(STAYS_QUEUED, cx),
            // It has left the queue, or does so any moment.
            PushFailure::Started => {
                if self.transcript.queued.iter().any(|it| it.id.as_ref() == Some(id)) {
                    self.note_push("It runs already", cx);
                }
            }
            PushFailure::Refused => {
                self.queue_error = Some(format!("Can't push the message. It stays queued. {error}").into());
            }
            // Hermes may have it, so look at what is true, and never send it again.
            PushFailure::Unsure => self.open(cx),
        }
    }

    fn note_push(&mut self, note: &'static str, cx: &mut Context<Self>) {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PUSH_NOTE).await;
            this.update(cx, |this, cx| {
                this.push_note = None;
                cx.notify();
            })
            .ok();
        });
        self.push_note = Some((note.into(), timer));
    }

    fn resume_queue(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.queue_error = None;
        cx.notify();
        let params = self.params(json!({}));
        cx.spawn(async move |this, cx| {
            // The gateway tells every app when it goes on.
            let Err(error) = gateway.call("prompt.resume_queue", params).await else { return };
            this.update(cx, |this, cx| {
                this.queue_error = Some(format!("Can't resume the queue. {error}").into());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The messages that wait for the current turn to end.
    pub(super) fn queue(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let queued = &self.transcript.queued;
        let count = queued.len();
        if count == 0 || self.transcript.begins_by_itself() {
            return None;
        }
        let is_paused = self.transcript.is_paused;
        let note = self.push_note.as_ref().map(|(note, _)| note.clone());
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .flex_none()
            .h(rems(1.5))
            .child(icon_slot().child(Icon::new(IconName::Inbox).xsmall()))
            .child(div().flex_none().child(if is_paused {
                format!("{count} queued, paused")
            } else {
                format!("{count} queued")
            }))
            .child(div().id("push-note").flex_1().min_w_0().truncate().when_some(note, |line, note| {
                line.text_color(theme.warning)
                    .child(note.clone())
                    .tooltip(move |window, cx| Tooltip::new(note.clone()).build(window, cx))
            }))
            .when(is_paused, |title| {
                title.child(
                    Button::new("resume-queue")
                        .xsmall()
                        .outline()
                        .label("Resume")
                        .disabled(!self.is_ready())
                        .on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx))),
                )
            });
        // The buttons are below each other, with an empty place where a row has none. A narrow tile has no space for that.
        let is_wide = rows_width("queue", window, cx) >= WIDE_QUEUE.to_pixels(window.rem_size());
        // They stay between two turns, when nothing can be pushed.
        let has_places = is_wide && queued.iter().any(|it| it.has_controls || self.is_pushing(it));
        // The next message can come under the pointer, and gets no click that was meant for the one before it.
        let next = self.next_to_push().map(|it| it.submission.clone());
        let look = next.map(|it| (Look::follow(format!("push-{it}").into(), window, cx), it));
        let rows = queued.iter().enumerate().map(|(index, message)| {
            let look = look.as_ref().filter(|it| it.1 == message.submission).map(|it| &it.0);
            let place = format!("{}/{count}", index + 1);
            // Once a message is gone, another one can come under the pointer.
            let cancel = Look::follow(format!("cancel-{}", message.submission).into(), window, cx);
            self.queued_message(place, message, (look, &cancel), has_places, theme, cx).into_any_element()
        });
        let rows = rows.collect::<Vec<_>>();
        let (list, least) = scrolling_rows("queue", rows, MOST_QUEUE, window, cx);
        // It gives way in a low tile, so that the message box stays.
        let card = div()
            .flex()
            .flex_col()
            .min_h(AROUND_QUEUE.to_pixels(window.rem_size()) + least)
            .p_1()
            .pr_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .text_xs();
        Some(card.text_color(theme.muted).child(title).child(list).into_any_element())
    }

    /// How high the queue is where it has all the space that it wants, with the space below it.
    pub(super) fn queue_height(&self, window: &mut Window, cx: &mut Context<Self>) -> Pixels {
        if self.transcript.queued.is_empty() || self.transcript.begins_by_itself() {
            return Pixels::ZERO;
        }
        let rem = window.rem_size();
        let rows = rows_height("queue", window, cx).min(MOST_QUEUE.to_pixels(rem));
        rows + (AROUND_QUEUE + rems(0.5)).to_pixels(rem)
    }

    /// A message of the queue. It gets an arrow if there is a `look` at that, and the button
    /// that cancels it always has one. If it `has_places` for the
    /// pencil and the arrow, they stay empty where it has none.
    fn queued_message(
        &self,
        place: String,
        message: &Queued,
        (look, cancel_look): (Option<&Entity<Look>>, &Entity<Look>),
        has_places: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let text = refs::summary(message.text());
        let is_long = text.chars().count() > SHORT_QUEUED || message.text().trim().contains('\n');
        let is_open = is_long && self.open_queued.contains(&message.submission);
        let text = if is_open { refs::readable(message.text()) } else { text };
        // What Hermes says is one line, as it is between the messages.
        let lines =
            if matches!(message.item, Item::Notice(_) | Item::News { .. } | Item::Task(_)) { 1 } else { 2 };
        let submission = message.submission.clone();
        let id = message.id.clone();
        // The gateway can't be asked about a message that it doesn't have yet.
        let is_cancelling = id.as_ref().is_some_and(|id| self.cancelling.contains(id));
        // Once the running turn has it, Hermes can't take it back.
        let is_pushing = self.is_pushing(message);
        // While the user changes it, only that can happen to it.
        let is_edited = id.is_some() && self.edited_queued() == id.as_ref();
        let can_cancel = self.is_at_rest() && id.is_some() && !is_cancelling && !is_pushing && !is_edited;
        // Nobody would read it, whatever it says.
        let is_closed = self.is_closed();
        let edit = if is_closed { None } else { self.edit_queued_button(message, theme, cx) };
        let push = if is_pushing {
            // It has the size of the button, so that the other one stays where it is.
            let sign = div().id(SharedString::from(format!("pushing-{submission}")));
            let sign = sign.flex().flex_none().size_5().items_center().justify_center();
            let sign = sign.child(loader(12., theme.accent)).on_click(|_, _, cx| cx.stop_propagation());
            let tooltip = "On its way into the running work";
            Some(sign.tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx)).into_any_element())
        } else {
            let why_not = message.why_not_pushed();
            id.clone().zip(look).filter(|_| !is_closed).map(|(id, look)| {
                let button = Button::new(SharedString::from(format!("push-{submission}")))
                    .xsmall()
                    .ghost()
                    // Without a color, it gets that of a button that can't be pressed.
                    .icon(push_icon().when(why_not.is_none(), |icon| icon.text_color(theme.muted)))
                    .tooltip(why_not.unwrap_or("Push it into the running work"))
                    .disabled(why_not.is_some() || !self.is_ready() || is_cancelling || is_edited)
                    .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        // The second click of a double click can meet the next message.
                        if click.click_count() == 1 {
                            this.push_queued(id.clone(), cx);
                        }
                    }));
                guard(div().child(button), look).into_any_element()
            })
        };
        let cancel = Button::new(SharedString::from(format!("cancel-{submission}")))
            .xsmall()
            .ghost()
            .icon(Icon::new(IconName::Close).text_color(theme.muted))
            .tooltip("Cancel this message")
            .disabled(!can_cancel)
            .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if let Some(id) = id.clone().filter(|_| click.click_count() == 1) {
                    this.cancel_queued(id, cx);
                }
            }));
        let cancel = guard(div().child(cancel), cancel_look);
        let text = div()
            .min_w_0()
            .text_color(theme.text)
            .when(!is_open, |text| text.line_clamp(lines).text_ellipsis())
            .child(SharedString::from(text));
        // The queue of Hermes doesn't say it for the messages of other apps.
        let quote = self.transcript.quote_of(&message.submission);
        let quote = quote.map(|it| quote_line(SharedString::from(format!("quote-{submission}")), it, theme));
        let text = div().flex_1().min_w_0().flex().flex_col().children(quote).child(text);
        let icon = if is_open { IconName::ChevronDown } else { IconName::ChevronRight };
        let sign = is_long.then(|| Icon::new(icon).xsmall().mt(rems(0.3125)));
        let edit = edit.map(IntoElement::into_any_element);
        let buttons = [edit, push].into_iter().filter_map(|button| {
            button.or_else(|| has_places.then(|| div().flex_none().size_5().into_any_element()))
        });
        let buttons = div().flex().children(buttons).child(cancel);
        div()
            .id(SharedString::from(format!("queued-{submission}")))
            .flex()
            .flex_none()
            // In a narrow tile, the buttons go below the text, which would have no space beside them.
            .flex_wrap()
            .items_start()
            .gap_x_2()
            .px_1()
            .py_1()
            .rounded_sm()
            .hover(|style| style.bg(theme.hover))
            .when(is_long, |row| {
                row.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    if !this.open_queued.remove(&submission) {
                        this.open_queued.insert(submission.clone());
                    }
                    cx.notify();
                }))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(rems(7.))
                    .gap_2()
                    .child(div().flex_none().child(place))
                    .child(text),
            )
            .child(div().flex().flex_none().ml_auto().gap_2().children(sign).child(buttons))
    }
}

#[cfg(test)]
mod tests {
    use super::PushFailure;
    use crate::gateway::Refusal;
    use anyhow::anyhow;
    use serde_json::Value;

    #[test]
    fn a_message_that_was_not_pushed_is_never_lost_or_sent_twice() {
        let refused = |code, message: &str| {
            PushFailure::of(&Refusal { code, message: message.into(), data: Value::Null }.into())
        };
        assert_eq!(refused(4001, "steer_unavailable"), PushFailure::Waits);
        assert_eq!(refused(4001, "session_idle"), PushFailure::Waits);
        assert_eq!(refused(4001, "admission_started"), PushFailure::Started);
        assert_eq!(refused(4001, "unsupported_control"), PushFailure::Refused);
        // It may have happened, so the app looks.
        assert_eq!(refused(5010, "storage_unavailable"), PushFailure::Unsure);
        assert_eq!(PushFailure::of(&anyhow!("The connection is lost.")), PushFailure::Unsure);
    }
}
