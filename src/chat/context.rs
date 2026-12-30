//! How full the context of the chat is, at the end of the line below the message box, and the popup that says what
//! fills it and can compress it.
//!
//! To compress costs money and takes minutes. So it goes out once for a click, and never again by itself. Hermes
//! answers changes of chats one after the other on each connection, and would answer nothing else on it in the
//! meantime, for any chat. So this one has a connection of its own, which ends with it.

use super::{BUTTON, ChatView, Loading, read::read_page};
use crate::{
    ago::now,
    api::Session,
    context::{Asked, Fill, Gauge, Now, Outcome, Part, has_compressed, is_compressing, last_summary, parts},
    gateway::{self, Gateway, Refusal, is_unknown},
    theme::{Theme, beside_text, loader, ring, small_text_width},
    transcript::{Event, Phase},
    usage::words::short,
};
use anyhow::Result;
use async_io::Timer;
use futures::{FutureExt, future::FusedFuture, select_biased};
use gpui::{
    Anchor, AnyElement, Context, Div, FontWeight, Pixels, SharedString, Task, Window, div, prelude::*, px,
    relative, rems,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    popover::Popover,
};
use serde_json::{Value, json};
use std::{pin::Pin, sync::Arc, time::Duration};
use uuid::Uuid;

const NAME: &str = "Context";

/// The size of the ring, in pixels if the text has its usual size.
const RING: f32 = 12.;

/// How often the app asks for the present state of a chat that changes all the time.
const TRIES: usize = 3;

/// After a lost answer, the app looks again after these pauses, in seconds. Hermes gives up after eleven minutes.
const PAUSES: [u64; 14] = [1, 3, 10, 30, 60, 60, 60, 60, 60, 60, 60, 60, 60, 60];

const LOST: &str =
    "Hermes didn't say whether it compressed the chat. Look at the messages before you try again.";
const UNCHANGED: &str = "Not compressed. Something failed on the way, and the chat is as it was.";

#[derive(Default)]
pub(super) struct State {
    gauge: Gauge,
    popup: Option<Popup>,
    /// The one question for what fills it that is on its way, for the popup or for the number alone.
    asking: Option<(Asked, Task<()>)>,
    compressing: Option<Compressing>,
    /// What came of it, until the chat is read again.
    ending: Option<Ending>,
    pub error: Option<SharedString>,
    /// Hermes doesn't know what fills a context.
    is_too_old: bool,
}

struct Popup {
    answer: Answer,
}

#[derive(Clone)]
enum Answer {
    Loading,
    Known(Vec<Part>),
    Failed,
}

struct Compressing {
    since: f64,
    /// Hermes told all apps that the chat is compressed. That can come although the answer is lost.
    heard: Option<Value>,
    _task: Task<()>,
}

#[derive(Debug, PartialEq)]
enum Ending {
    Known(Outcome),
    /// The stored rows have to say it. This is the last summary that they had before.
    Compare(Option<i64>),
}

impl State {
    pub fn is_compressing(&self) -> bool {
        self.compressing.is_some()
    }

    /// Since when Hermes compresses the chat, in seconds since the Unix epoch.
    pub fn since(&self) -> Option<f64> {
        self.compressing.as_ref().map(|it| it.since)
    }

    /// Stops waiting for what fills the context, since the connection that was asked is gone.
    pub fn stop_asking(&mut self) {
        self.asking = None;
        if let Some(popup) = &mut self.popup
            && matches!(popup.answer, Answer::Loading)
        {
            popup.answer = Answer::Failed;
        }
    }
}

impl ChatView {
    /// Takes the state of the chat, which was just read, and says what came of compressing it.
    pub(super) fn context_read(&mut self, snapshot: &Value, rows: &[Value], cx: &mut Context<Self>) {
        self.context.gauge.open(snapshot, self.model.current.as_ref());
        let outcome = match self.context.ending.take() {
            Some(Ending::Known(outcome)) => Some(outcome),
            Some(Ending::Compare(before)) if last_summary(rows) > before => {
                Some(Outcome::Done("Compressed".into()))
            }
            Some(Ending::Compare(_)) => Some(Outcome::Unknown),
            None => None,
        };
        match outcome {
            Some(Outcome::Done(text)) => self.transcript.add_note(text, rows),
            Some(Outcome::Failed(text)) => self.context.error = Some(text.into()),
            Some(Outcome::Unknown) => self.context.error = Some(LOST.into()),
            None => return,
        }
        if let Some(popup) = &mut self.context.popup {
            // What it listed is from before.
            popup.answer = Answer::Loading;
            self.ask_breakdown(cx);
        }
    }

    /// Follows a live event, after the model did.
    pub(super) fn follow_context(&mut self, event: &Event) {
        self.context.gauge.follow(event, self.model.current.as_ref());
        if has_compressed(event) {
            match &mut self.context.compressing {
                Some(compressing) => compressing.heard = Some(event.payload.clone()),
                // Another app did it, so the messages here are old.
                None => self.transcript.is_stale = true,
            }
        }
    }

    fn context_now(&self) -> Now {
        let phase = self.transcript.phase;
        Now {
            is_offline: self.gateway.is_none(),
            is_compressing: self.context.is_compressing(),
            is_unread: self.loading != Loading::Done,
            is_empty: self.key.is_new() || self.transcript.entries().is_empty(),
            asks: !self.transcript.prompts.is_empty(),
            is_working: phase != Phase::Idle,
            is_lost: self.transcript.lost.is_some(),
            has_queue: !self.transcript.queued.is_empty(),
            is_sending: self.sending > 0 || self.is_preparing || self.has_no_answer,
            is_changing_model: self.model.wanted.is_some() || self.model.question.is_some(),
        }
    }

    /// Asks for the number if nothing is known about it. This comes with each frame of the chat, so only a chat that
    /// is shown in a tile asks, and none that is only read ahead or closed.
    pub(super) fn find_fill(&mut self, cx: &mut Context<Self>) {
        if !self.context.is_too_old
            && self.context_now().can_ask_fill()
            && self.context.gauge.is_wanted(self.model.current.as_ref())
        {
            self.ask_breakdown(cx);
        }
    }

    /// Asks Hermes what fills the context, which also says how full it is. It builds no agent and costs nothing.
    fn ask_breakdown(&mut self, cx: &mut Context<Self>) {
        let model = self.model.current.as_ref();
        let about = self.context.gauge.about(&self.session_id, model);
        if self.context.asking.as_ref().is_some_and(|(asked, _)| *asked == about) {
            return;
        }
        let Some(gateway) = self.gateway.clone().filter(|_| !self.key.is_new()) else {
            return self.context.stop_asking();
        };
        let asked = self.context.gauge.ask(&self.session_id, model);
        let params = self.params(json!({}));
        let task = cx.spawn(async move |this, cx| {
            let answer = gateway.call("session.context_breakdown", params).await.ok_or_unknown();
            this.update(cx, |this, cx| this.breakdown_arrived(answer, cx)).ok();
        });
        self.context.asking = Some((asked, task));
    }

    fn breakdown_arrived(&mut self, answer: Option<Option<Value>>, cx: &mut Context<Self>) {
        let Some((asked, _)) = self.context.asking.take() else { return };
        let model = self.model.current.as_ref();
        let popup = &mut self.context.popup;
        match answer {
            Some(Some(answer)) => {
                let is_new = self.context.gauge.read(&answer, &asked, &self.session_id, model);
                match popup {
                    Some(popup) => popup.answer = Answer::Known(parts(&answer)),
                    None if !is_new => return,
                    None => {}
                }
            }
            Some(None) => match popup {
                // What is listed already stays.
                Some(popup) if matches!(popup.answer, Answer::Loading) => popup.answer = Answer::Failed,
                _ => return,
            },
            None => {
                self.context.is_too_old = true;
                if let Some(it) = popup {
                    it.answer = Answer::Known(Vec::new());
                }
                if self.context.gauge.fill(model).is_none() {
                    // There is nothing to say, as in a Hermes that never says how full the context is.
                    *popup = None;
                }
            }
        }
        cx.notify();
    }

    /// Opens the popup, if this chat has one.
    pub(super) fn open_context(&mut self, cx: &mut Context<Self>) -> bool {
        if self.context_end().is_none() {
            return false;
        }
        self.context.popup = Some(Popup { answer: Answer::Loading });
        self.ask_breakdown(cx);
        cx.notify();
        true
    }

    /// Compresses the chat, or says why that can't be done now.
    pub(super) fn try_compress(&mut self, cx: &mut Context<Self>) -> Result<(), &'static str> {
        self.context_now().why_not().map_or(Ok(()), Err)?;
        self.compress(cx);
        Ok(())
    }

    fn compress(&mut self, cx: &mut Context<Self>) {
        let (Some(gateway), Some(session)) = (self.gateway.clone(), self.session.clone()) else { return };
        if self.context_now().why_not().is_some() {
            return;
        }
        let params = self.params(json!({
            "operation": "compress",
            "expected_revision": self.model.revision,
            "expected_generation": self.model.generation,
        }));
        let working = cx.background_spawn(compress(session, gateway, self.page_params(None), params));
        let task = cx.spawn(async move |this, cx| {
            let ending = working.await;
            this.update(cx, |this, cx| this.compressed(ending, cx)).ok();
        });
        self.context.error = None;
        self.context.compressing = Some(Compressing { since: now(), heard: None, _task: task });
        self.tick(cx);
        cx.emit(super::ChatEvent::Changed);
        cx.notify();
    }

    fn compressed(&mut self, ending: Ending, cx: &mut Context<Self>) {
        let heard = self.context.compressing.take().and_then(|it| it.heard);
        let ending = match (ending, heard) {
            (Ending::Compare(_), Some(answer)) => Ending::Known(Outcome::parse(&answer)),
            (ending, _) => ending,
        };
        if let Ending::Known(Outcome::Failed(text)) = ending {
            self.context.error = Some(text.into());
        } else {
            // Without a connection, the chat is read once there is one.
            self.context.ending = Some(ending);
            self.open(cx);
        }
        cx.emit(super::ChatEvent::Changed);
        cx.notify();
    }

    /// Whether the line below the message box has the end with the context: its number, if that is known, and whether
    /// it has a ring.
    fn context_end(&self) -> Option<(Option<Fill>, bool)> {
        let is_empty = self.key.is_new() || self.transcript.entries().is_empty();
        let fill = self.context.gauge.fill(self.model.current.as_ref()).filter(|_| !is_empty);
        let has_ring = fill.is_some() || self.context.popup.is_some();
        let can_ask = !is_empty && !self.context.is_too_old && self.is_live();
        (has_ring || can_ask).then_some((fill, has_ring))
    }

    /// How wide the end of the line is, with the word and without, also if there is nothing to draw yet. The space is
    /// that of the widest number, so that nothing moves when it comes.
    pub(super) fn context_widths(&self, window: &Window) -> Option<(Pixels, Pixels)> {
        self.context_end()?;
        let rem = window.rem_size();
        let width = |text: &'static str, weight| small_text_width(text.into(), weight, window).ceil();
        let gap = rems(0.5).to_pixels(rem);
        // What the button has at its start. At its end, that is beside the edge.
        let button = rems(0.25).to_pixels(rem);
        let bare = button + number_width(window);
        Some((bare + gap + width(NAME, None), bare))
    }

    /// The end of the line below the message box. The word goes before the number does.
    pub(super) fn context_sign(
        &self,
        has_word: bool,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (fill, has_ring) = self.context_end()?;
        // Where nothing is known, the word alone leads to the popup, and says nothing that could be taken for a 0.
        if !has_ring && !has_word {
            return None;
        }
        let is_open = self.context.popup.is_some();
        let color = fill.and_then(|fill| fill.color(theme));
        let label = div().flex().items_center().gap_2().text_xs().text_color(theme.faint);
        let label = label
            .children(has_word.then(|| div().when_some(color, |it, color| it.text_color(color)).child(NAME)));
        // The number ends at the edge, and the word stands before the space of the widest one.
        let end = div().flex_none().w(number_width(window)).flex().justify_end().items_center().gap_2();
        let end = end.when(has_ring, |it| {
            let share = fill.map_or(0., |fill| fill.share());
            it.child(beside_text().child(ring(share, RING, color.unwrap_or(theme.muted), theme.border)))
        });
        let number = fill.map(|fill| {
            let number = div().font_weight(FontWeight::MEDIUM).text_color(color.unwrap_or(theme.text));
            number.child(fill.percent_text())
        });
        let label = label.child(end.children(number));
        let hint = match fill {
            Some(fill) => [Some(fill.text()), self.context.gauge.compressed()].into_iter().flatten(),
            None => [Some("What fills the context".to_owned()), None].into_iter().flatten(),
        };
        let hint = hint.collect::<Vec<_>>().join(", ");
        // The names have the chat in them, or an open popup would stay for another one.
        let chat = format!("{}/{}/{}", self.key.machine, self.key.profile, self.key.id);
        let button = Button::new(SharedString::from(format!("context-button {chat}")))
            .ghost()
            .xsmall()
            .h(rems(1.))
            .px_1()
            .when(!is_open, |it| it.tooltip(hint))
            .child(label);
        let popup = is_open.then(|| self.context_popup(theme, window, cx));
        let popup = std::cell::RefCell::new(popup);
        let this = cx.weak_entity();
        let popover = Popover::new(SharedString::from(format!("context {chat}")))
            .anchor(Anchor::BottomRight)
            .trigger(button)
            .open(is_open)
            .on_open_change(move |is_open, _, cx| {
                this.update(cx, |this, cx| {
                    if !*is_open {
                        this.context.popup = None;
                    } else if this.context.popup.is_none() {
                        this.open_context(cx);
                    }
                    cx.notify();
                })
                .ok();
            })
            .content(move |_, _, _| div().children(popup.borrow_mut().take()));
        // The area under the pointer is a little wider than what is at the edge.
        let sign = div().flex_none().mr(rems(-0.25)).child(popover);
        Some(sign.into_any_element())
    }

    fn context_popup(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let small = || div().text_xs().text_color(theme.muted);
        let fill = self.context.gauge.fill(self.model.current.as_ref());
        let title = div().flex().justify_between().font_weight(FontWeight::SEMIBOLD).child(NAME);
        let title = title.children(fill.map(|fill| {
            let color = fill.color(theme);
            div().when_some(color, |it, color| it.text_color(color)).child(fill.percent_text())
        }));
        let numbers = [fill.map(|fill| fill.text()), self.context.gauge.compressed()];
        let numbers = numbers.into_iter().flatten().collect::<Vec<_>>().join(", ");
        let head = div().flex().flex_col().gap_1().child(title);
        let head = head.when(!numbers.is_empty(), |it| it.child(small().child(numbers)));
        let answer = self.context.popup.as_ref().map(|popup| &popup.answer);
        let fills = match answer {
            None | Some(Answer::Loading) => {
                let place = div().h(rems(7.)).flex().items_center().justify_center();
                Some(place.child(loader(16., theme.muted)))
            }
            Some(Answer::Known(parts)) if parts.is_empty() => None,
            Some(Answer::Known(parts)) => Some(what_fills(parts, theme, window)),
            Some(Answer::Failed) => {
                Some(small().child("Hermes didn't say what fills it. Open this again to ask."))
            }
        };
        let now = self.context_now();
        let why_not = now.why_not();
        let action = div().min_h(BUTTON).flex().items_center().gap_2();
        let action = match now.is_compressing {
            true => action.child(loader(12., theme.accent)).child("Compressing"),
            false => action.child(
                Button::new("compress")
                    .outline()
                    .small()
                    .flex_none()
                    .label("Compress now")
                    .disabled(why_not.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.compress(cx))),
            ),
        };
        let action = action.children(why_not.map(|why| small().min_w_0().child(why)));
        let about = "Hermes sums up the older messages. Details can get lost, and it uses your plan.";
        let below = div().flex().flex_col().gap_2().child(action).child(small().child(about));
        let popup =
            div().w(rems(19.)).max_w_full().flex().flex_col().gap_3().text_sm().text_color(theme.text);
        popup.child(head).children(fills).child(below)
    }
}

/// The space of the ring with the widest number.
fn number_width(window: &Window) -> Pixels {
    let rem = window.rem_size();
    let widest = small_text_width("100%".into(), Some(FontWeight::MEDIUM), window).ceil();
    rems(RING / 16.).to_pixels(rem) + rems(0.5).to_pixels(rem) + widest
}

/// A bar that is divided like the context, and what its parts are.
fn what_fills(parts: &[Part], theme: Theme, window: &Window) -> Div {
    let all: u64 = parts.iter().map(|part| part.tokens).sum();
    let bar = parts.iter().enumerate().map(|(rank, part)| {
        let share = part.tokens as f32 / all.max(1) as f32;
        div().h_full().min_w(px(2.)).w(relative(share)).bg(theme.shade(rank))
    });
    let bar = div().h(rems(0.5)).flex().gap(px(1.)).rounded_sm().overflow_hidden().children(bar);
    let rows = parts.iter().enumerate().map(|(rank, part)| {
        let mark = div().flex_none().w(rems(0.1875)).h(rems(0.75)).rounded_sm().bg(theme.shade(rank));
        let row = div().flex().items_center().gap_2().text_xs().child(mark);
        row.child(div().flex_1().min_w_0().truncate().child(part.name.clone()))
            .child(div().flex_none().text_color(theme.muted).child(short(part.tokens)))
    });
    let note =
        div().text_xs().text_color(theme.muted).child("What fills it, in tokens. Hermes estimates this.");
    // In a low window, the list scrolls, so that the button stays.
    let around = rems(14.).to_pixels(window.rem_size());
    let most = (window.viewport_size().height - around).max(rems(3.).to_pixels(window.rem_size()));
    let rows = div().flex().flex_col().gap_1().children(rows);
    let rows = div().id("parts").max_h(most).overflow_y_scroll().child(rows);
    div().flex().flex_col().gap_2().child(bar).child(rows).child(note)
}

trait OrUnknown {
    /// Nothing if Hermes is too old, and else its answer, if there is one.
    fn ok_or_unknown(self) -> Option<Option<Value>>;
}

impl OrUnknown for Result<Value> {
    fn ok_or_unknown(self) -> Option<Option<Value>> {
        match self {
            Err(error) if is_unknown(&error) => None,
            answer => Some(answer.ok()),
        }
    }
}

/// A connection for one long request.
pub struct Line {
    gateway: Arc<Gateway>,
    driver: Driver,
}

type Driver = Pin<Box<dyn FusedFuture<Output = ()> + Send>>;

impl Line {
    pub async fn open(session: &Session) -> Result<Self> {
        // The address has a ticket in it, so it is never in an error.
        let url = session.run(|client| client.socket_url())?;
        let (gateway, _, driver) = gateway::connect(&url).await?;
        Ok(Self { gateway, driver: Box::pin(driver.fuse()) })
    }

    /// `payload` says how the chat is compressed. If it is only a preview, Hermes changes and spends nothing, but checks
    /// the same as before the real thing, and waits for one that goes on.
    async fn mutate(&mut self, params: &Value, payload: Value) -> Result<Value> {
        let mut params = params.clone();
        params["request_id"] = Uuid::new_v4().to_string().into();
        params["payload"] = payload;
        self.work("session.mutate", params).await
    }

    pub async fn work(&mut self, method: &str, params: Value) -> Result<Value> {
        drive(&mut self.driver, self.gateway.work(method, params)).await
    }

    /// The same for what Hermes has to reach other machines for.
    pub async fn reach(&mut self, method: &str, params: Value) -> Result<Value> {
        drive(&mut self.driver, self.gateway.reach(method, params)).await
    }

    /// Waits for something else, while the connection stays alive.
    pub async fn wait<T>(&mut self, until: impl Future<Output = T>) -> T {
        drive(&mut self.driver, until).await
    }
}

async fn drive<T>(driver: &mut Driver, answer: impl Future<Output = T>) -> T {
    let answer = answer.fuse();
    futures::pin_mut!(answer);
    loop {
        select_biased! {
            answer = answer => return answer,
            () = driver.as_mut() => {}
        }
    }
}

/// The state that the chat has now, if Hermes refused something because it is another one than the app said.
fn present_state(refusal: &Refusal) -> Option<&Value> {
    matches!(refusal.message.as_str(), "revision_conflict" | "stale_generation").then_some(&refusal.data)
}

/// Compresses the chat, and asks for that only once, whatever happens. What it asks before that is free, so that the
/// request isn't refused because the app didn't know the newest state of the chat.
async fn compress(session: Session, gateway: Arc<Gateway>, page: Value, mut params: Value) -> Ending {
    let failed = |reason: String| Ending::Known(Outcome::Failed(format!("Not compressed. {reason}")));
    let before = match read_page(&gateway, page).await {
        Ok(page) => last_summary(&page.rows),
        Err(error) => return failed(error.to_string()),
    };
    let Ok(mut line) = Line::open(&session).await else {
        return failed("Hermes can't be reached.".into());
    };
    let mut is_settled = false;
    for _ in 0..TRIES {
        let error = match line.mutate(&params, json!({"preview": true})).await {
            Ok(_) => {
                is_settled = true;
                break;
            }
            Err(error) => error,
        };
        let Some(refusal) = error.downcast_ref::<Refusal>() else { return failed(error.to_string()) };
        let Some(state) = present_state(refusal) else {
            return match Outcome::refused(refusal) {
                Outcome::Unknown => failed("Something in Hermes failed. Try again later.".into()),
                outcome => Ending::Known(outcome),
            };
        };
        for (name, now) in
            [("expected_revision", "revision"), ("expected_generation", "execution_generation")]
        {
            if !state[now].is_null() {
                params[name] = state[now].clone();
            }
        }
    }
    if !is_settled {
        return failed("The chat changes all the time. Try again later.".into());
    }
    let outcome = match line.mutate(&params, json!({})).await {
        Ok(answer) => Outcome::parse(&answer),
        Err(error) => error.downcast_ref().map_or(Outcome::Unknown, Outcome::refused),
    };
    if outcome != Outcome::Unknown {
        return Ending::Known(outcome);
    }
    drop(line);
    match is_as_before(&session, &params).await {
        true => Ending::Known(Outcome::Failed(UNCHANGED.into())),
        false => Ending::Compare(before),
    }
}

/// Finds out after a lost answer whether the chat is still as it was, once Hermes doesn't compress it any more. If that
/// can't be found out, it says no.
async fn is_as_before(session: &Session, params: &Value) -> bool {
    for pause in PAUSES {
        Timer::after(Duration::from_secs(pause)).await;
        let Ok(mut line) = Line::open(session).await else { continue };
        match line.mutate(params, json!({"preview": true})).await {
            Ok(_) => return true,
            Err(error) => match error.downcast_ref::<Refusal>() {
                Some(refusal) if !is_compressing(refusal) && refusal.is_sure() => return false,
                _ => {}
            },
        }
    }
    false
}
