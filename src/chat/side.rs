//! The card for questions on the side, with a field of its own. So the message box always sends a message, and its
//! draft, its answers and the queue have nothing to do with this.
//!
//! What was asked is only here, and never goes into the messages. Closing the card only hides it.

use super::{
    ChatEvent, ChatView, Loading, Reply, ReplyPart,
    cards::{Asking, card_button, card_buttons, card_title},
    elapsed, reply_text,
};
use crate::{
    ago::now,
    attachment,
    gateway::Refusal,
    highlight,
    ids::TaskId,
    lazy::LazyColumn,
    refs::{self, Part},
    side::{self, Question, Questions, Receipt, State},
    theme::{Theme, icon_slot, loader, message_box, selectable, side_icon},
    transcript::Event,
    voice::Dictates,
};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable, Point, Rems, ScrollHandle, SharedString,
    Window, div, prelude::*, px, rems,
};
use gpui_kit::component::{
    Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    clipboard::Clipboard,
    input::{Escape, InputEvent, TextareaState},
};
use serde_json::json;
use std::{collections::HashMap, rc::Rc};

/// The id of the card, and of what scrolls in it.
const CARD: &str = "side";

/// How high the questions with their answers can get.
const MOST: Rems = rems(20.);

/// How many lines the field has at most.
const MOST_ROWS: usize = 5;

/// In a tile that isn't wider, the button has only its sign.
const NARROW: Rems = rems(26.);

const NO_FILES: &str = "A question on the side can't have files.";
const NO_REPLY: &str = "A question on the side can't be a reply. Take the reply away first.";
const NOT_OFFERED: &str = "This Hermes can't answer questions on the side in this chat.";

/// The key that opens the card, for tooltips.
const KEY: &str = if cfg!(target_os = "macos") { "Cmd+B" } else { "Ctrl+B" };

#[derive(Default)]
pub(super) struct Side {
    questions: Questions,
    /// The formatted answers, by the key of their question.
    answers: HashMap<u64, Reply>,
    field: Option<Entity<TextareaState>>,
    is_open: bool,
    /// Why something can't go with a question.
    note: Option<&'static str>,
    offer: Offer,
    /// A new question is at the top, so the card has to show that.
    goes_to_top: bool,
    /// What the user has to see in a low tile, where the cards scroll.
    view: Option<View>,
}

#[derive(Clone, Copy)]
pub(super) enum View {
    /// The user opened the card, and types there.
    Card,
    /// It is hidden again, and a question of Hermes comes first.
    Top,
}

/// Whether Hermes can answer such questions in this chat.
#[derive(Clone, Copy, Default, PartialEq)]
enum Offer {
    #[default]
    NotAsked,
    Asking,
    Made,
    /// It is too old, or the chat can only be read.
    None,
}

/// What stays here while the chat isn't in memory.
#[derive(Default)]
pub struct Kept {
    questions: Questions,
    draft: SharedString,
    is_open: bool,
}

impl View {
    /// Which of the cards that is, if the one for the side has `before` others above it.
    pub fn index(self, before: usize) -> usize {
        match self {
            Self::Card => before,
            Self::Top => 0,
        }
    }
}

impl Kept {
    pub fn is_empty(&self) -> bool {
        self.questions.is_empty() && self.draft.is_empty()
    }
}

impl Side {
    /// Another connection can have another Hermes.
    pub(super) fn reset(&mut self) {
        self.offer = Offer::NotAsked;
    }

    pub(super) fn is_waiting(&self) -> bool {
        self.questions.is_waiting()
    }

    /// The text may have another size.
    pub(super) fn forget_heights(&self) {
        self.answers.values().for_each(|answer| answer.heights.borrow_mut().forget_all());
    }
}

impl ChatView {
    /// Whether an answer to a question on the side is expected, which only this app would ever show.
    pub fn is_asked_aside(&self) -> bool {
        self.side.is_waiting()
    }

    /// The same, or an answer may be lost but can still come. Such a chat has to be followed, also without a tab.
    pub fn can_hear_aside(&self) -> bool {
        self.side.questions.can_be_answered()
    }

    /// Whether there are questions on the side, which Hermes doesn't keep.
    pub(super) fn has_side_questions(&self) -> bool {
        !self.side.questions.is_empty()
    }

    /// Asks once for each connection whether Hermes knows such questions, with one that has no words. It refuses that
    /// before it does anything. This comes with each frame, so only a chat that is shown asks.
    pub(super) fn find_side(&mut self, cx: &mut Context<Self>) {
        if self.side.offer != Offer::NotAsked || !self.is_live() || self.subscription.is_none() {
            return;
        }
        let Some(gateway) = self.gateway.clone() else { return };
        self.side.offer = Offer::Asking;
        let params = self.params(json!({"text": ""}));
        cx.spawn(async move |this, cx| {
            let answer = gateway.call("prompt.btw", params).await;
            this.update(cx, |this, cx| {
                if this.side.offer == Offer::Asking && this.gateway.as_ref() == Some(&gateway) {
                    this.side.offer = if side::is_offered(&answer) { Offer::Made } else { Offer::None };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether the chat has a way in. Hermes sends the answer only to a chat that is followed.
    fn offers_side(&self) -> bool {
        self.side.offer == Offer::Made && self.subscription.is_some()
    }

    /// The button at the end of the line that says what Hermes does. If there is something in the card, it is also there
    /// without that line, so that what was hidden is found again.
    pub(super) fn side_button(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let count = self.side.questions.all().len();
        if self.side.is_open || (count == 0 && !self.can_ask_aside()) {
            return None;
        }
        let is_narrow = self.sizes.width.is_some_and(|width| width < NARROW.to_pixels(window.rem_size()));
        let hint = match count {
            0 => format!("Ask something about this chat, and Hermes goes on with its work ({KEY})"),
            _ => format!("Show your questions on the side ({KEY})"),
        };
        let button = Button::new("ask-aside").ghost().xsmall().icon(side_icon()).tooltip(hint);
        let label = match count {
            0 => "Ask on the side".into(),
            _ => format!("On the side ({count})"),
        };
        let button = button.when(!is_narrow, |it| it.label(label));
        let button = button.on_click(cx.listener(|this, _, window, cx| this.open_side(window, cx)));
        Some(div().flex_none().ml_auto().child(button))
    }

    /// Whether the card is hidden with questions in it.
    pub(super) fn hides_side(&self) -> bool {
        !self.side.is_open && !self.side.questions.is_empty()
    }

    /// The key opens the card or goes to it, and in its field it closes it.
    pub fn toggle_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_in_side_field(window, cx) {
            self.close_side(window, cx);
        } else if self.side.is_open || self.offers_side() || !self.side.questions.is_empty() {
            self.open_side(window, cx);
        }
    }

    /// Whether the user types a question on the side now.
    pub(super) fn is_in_side_field(&self, window: &Window, cx: &gpui::App) -> bool {
        let is_focused = |field: &Entity<TextareaState>| field.focus_handle(cx).is_focused(window);
        self.side.is_open && self.side.field.as_ref().is_some_and(is_focused)
    }

    pub(super) fn open_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_side(window, cx).update(cx, |field, cx| field.focus(window, cx));
    }

    /// Shows the card, and leaves the cursor where it is.
    pub(super) fn show_side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        self.side.is_open = true;
        self.side.view = Some(View::Card);
        cx.notify();
        self.side_field(window, cx)
    }

    /// What has to come into view with this frame.
    pub(super) fn take_view(&mut self) -> Option<View> {
        self.side.view.take()
    }

    fn close_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.side.is_open = false;
        self.side.view = Some(View::Top);
        self.focus(window, cx);
        cx.notify();
    }

    fn side_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        if let Some(field) = &self.side.field {
            return field.clone();
        }
        let field = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, MOST_ROWS).submit_on_enter(true));
        cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { secondary, shift } if *secondary || !shift => this.ask_aside(window, cx),
            InputEvent::Change => {
                this.side.note = None;
                cx.notify();
            }
            // Its frame says whether Enter is for it.
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
            _ => {}
        })
        .detach();
        self.side.field = Some(field.clone());
        field
    }

    fn side_text(&self, cx: &gpui::App) -> SharedString {
        self.side.field.as_ref().map(|field| field.read(cx).value()).unwrap_or_default()
    }

    pub(super) fn has_side_draft(&self, cx: &gpui::App) -> bool {
        !self.side_text(cx).trim().is_empty()
    }

    pub(super) fn can_ask_aside(&self) -> bool {
        self.offers_side() && self.is_live()
    }

    /// Asks once what is in the field.
    fn ask_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_by_enter(true, window, cx) {
            return;
        }
        let text = self.side_text(cx).trim().to_owned();
        if let Some(field) = self.side.field.clone().filter(|_| !text.is_empty() && self.can_ask_aside()) {
            field.update(cx, |field, cx| field.set_value("", window, cx));
            self.send_aside(text, cx);
        }
    }

    /// Asks the words of `/btw` once, or says why it can't. Without words, it opens the card.
    pub(super) fn ask_words_aside(
        &mut self,
        words: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        match () {
            _ if !self.can_ask_aside() => return Err(NOT_OFFERED),
            _ if words.is_empty() => self.open_side(window, cx),
            _ if self.has_files() || self.attaching > 0 => return Err(NO_FILES),
            _ if self.quote.is_some() => return Err(NO_REPLY),
            _ => {
                self.show_side(window, cx);
                self.send_aside(words, cx);
            }
        }
        Ok(())
    }

    /// Asks once.
    fn send_aside(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let key = self.side.questions.ask(text.clone(), now());
        self.side.goes_to_top = true;
        let params = self.params(json!({"text": text}));
        // The answer only comes as long as the chat is followed.
        let subscription = self.subscription.clone();
        cx.spawn(async move |this, cx| {
            let answer = gateway.call("prompt.btw", params).await;
            drop(subscription);
            this.update(cx, |this, cx| {
                let receipt = match &answer {
                    Ok(answer) => match answer["task_id"].as_str() {
                        Some(task) => Receipt::Taken(TaskId::new(task.to_owned())),
                        None => Receipt::Lost,
                    },
                    Err(error) => match error.downcast_ref::<Refusal>() {
                        Some(refusal) if refusal.is_sure() => {
                            if side::ends_offer(refusal) {
                                this.side.offer = Offer::None;
                            }
                            Receipt::Refused(side::why(refusal))
                        }
                        _ => Receipt::Lost,
                    },
                };
                let answered = this.side.questions.settle(key, receipt);
                this.answered_aside(&answered, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.tick(cx);
        cx.notify();
    }

    /// Takes an answer, and returns whether the event was one. It is nothing for the messages.
    pub(super) fn hear_side(&mut self, event: &Event, cx: &mut Context<Self>) -> bool {
        let answered = self.side.questions.hear(event);
        self.answered_aside(&answered, cx);
        side::is_answer(event)
    }

    /// Follows the events since the last ones that were seen, after the chat was read again.
    pub(super) fn catch_up_side<'a>(
        &mut self,
        events: impl Iterator<Item = &'a Event>,
        has_gap: bool,
        cx: &mut Context<Self>,
    ) {
        for event in events {
            self.hear_side(event, cx);
        }
        if has_gap {
            self.side.questions.missed_events();
        }
    }

    fn answered_aside(&mut self, keys: &[u64], cx: &mut Context<Self>) {
        self.format_side(keys, cx);
        if !keys.is_empty() {
            self.side.is_open = true;
            cx.emit(ChatEvent::AnsweredAside);
            cx.notify();
        }
    }

    fn format_side(&mut self, keys: &[u64], cx: &mut Context<Self>) {
        for key in keys {
            let Some(State::Answered(text)) = self.side.questions.get(*key).map(|it| &it.state) else {
                continue;
            };
            // It is made without tools, so there is no file that it could name.
            let text = refs::without_files(text);
            highlight::prepare(&text, cx);
            self.side.answers.entry(*key).or_default().set(vec![Part::Text(text)], cx);
        }
    }

    /// What is only here, for when the chat is left.
    pub(super) fn take_side(&mut self, cx: &gpui::App) -> Kept {
        let draft = if self.has_side_draft(cx) { self.side_text(cx) } else { SharedString::default() };
        let Side { questions, is_open, .. } = std::mem::take(&mut self.side);
        Kept { questions, draft, is_open }
    }

    pub(super) fn set_side(&mut self, kept: Kept, window: &mut Window, cx: &mut Context<Self>) {
        if kept.is_empty() {
            return;
        }
        let Kept { questions, draft, is_open } = kept;
        let keys = questions.all().iter().map(|it| it.key).collect::<Vec<_>>();
        self.side.questions = questions;
        self.format_side(&keys, cx);
        self.side.is_open = is_open;
        self.side_field(window, cx).update(cx, |field, cx| field.set_value(draft, window, cx));
    }

    pub(super) fn side_card(
        &mut self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.side.is_open {
            return None;
        }
        let close = Button::new("close-aside").ghost().xsmall().icon(IconName::Close);
        let close = close.tooltip(format!("Hide this ({KEY})"));
        let close = close.on_click(cx.listener(|this, _, window, cx| this.close_side(window, cx)));
        let about = match self.quote {
            Some(_) => "This doesn't disturb Hermes. The reply is for your next message, and not for this.",
            None => "This doesn't disturb Hermes, and none of it is saved.",
        };
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .child(icon_slot().child(side_icon().small().text_color(theme.muted)))
            .child(card_title("On the side").flex_1().min_w_0().truncate())
            .child(close);
        let note = self.side.note.map(|note| div().text_xs().text_color(theme.error).child(note));
        let title = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(head)
            .child(self.side_input(theme, window, cx))
            .children(note)
            .child(div().text_xs().text_color(theme.muted).child(about));
        let questions = self.side.questions.all().iter().rev().enumerate();
        let questions = questions.map(|(index, it)| self.side_question(index == 0, it, theme, cx));
        let questions = questions.collect::<Vec<_>>();
        if std::mem::take(&mut self.side.goes_to_top) {
            // The one of `scroll_box`.
            let handle = window.use_keyed_state(SharedString::from(CARD), cx, |_, _| ScrollHandle::new());
            handle.read(cx).set_offset(Point::default());
        }
        let content = (!questions.is_empty()).then(|| div().children(questions));
        let card = Asking { id: CARD.into(), color: theme.muted, title, content, most: MOST, answers: None };
        Some(card.draw(window, cx))
    }

    fn side_input(&mut self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let field = self.side_field(window, cx);
        let is_focused = field.focus_handle(cx).is_focused(window);
        let this = cx.weak_entity();
        let paste = move |item: &ClipboardItem, _: &mut Window, cx: &mut gpui::App| {
            let has_files = attachment::from_clipboard(item).is_some();
            if has_files {
                this.update(cx, |this, cx| {
                    this.side.note = Some(NO_FILES);
                    cx.notify();
                })
                .ok();
            }
            has_files
        };
        let placeholder = ("Ask something about this chat…".into(), "Ask…".into());
        let text = message_box(&field, placeholder, paste, false, theme);
        let is_empty = self.side_text(cx).trim().is_empty();
        let missing = self.speech.dictation.blocks_sending(true);
        let ask = Button::new("send-aside")
            .outline()
            .small()
            .label("Ask")
            .tooltip(missing.unwrap_or("Ask on the side (Enter). It uses your plan."))
            .disabled(is_empty || missing.is_some() || !self.can_ask_aside())
            .on_click(cx.listener(|this, _, window, cx| this.ask_aside(window, cx)));
        div()
            .flex()
            .items_end()
            .gap_1()
            .pl_2()
            .rounded_sm()
            .border_1()
            .border_color(if is_focused { theme.accent } else { theme.border })
            .bg(theme.background)
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                // The key is for the list of the input method then.
                if !this.side.field.as_ref().is_some_and(|it| it.read(cx).is_composing()) {
                    this.close_side(window, cx);
                }
            }))
            .child(text.flex_1().min_w_0().overflow_hidden())
            // The button is at the height of the last line.
            .child(div().flex_none().py(px(6.)).pr(px(6.)).child(ask))
    }

    fn side_question(
        &self,
        is_first: bool,
        question: &Question,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = question.key;
        let remove = Button::new(("remove-aside", key))
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .tooltip(match question.state {
                State::Waiting => "Remove. Hermes still answers, but it isn't shown.",
                _ => "Remove this question and its answer",
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.side.questions.remove(key);
                this.side.answers.remove(&key);
                cx.notify();
            }));
        let copy = match &question.state {
            State::Answered(text) => {
                Some(Clipboard::new(("copy-aside", key)).value(SharedString::from(text.clone())))
            }
            _ => None,
        };
        let text = div().flex_1().min_w_0().child(selectable(("aside", key), question.text.clone()));
        let head = div()
            .flex()
            .items_start()
            .gap_1()
            .pl_2()
            .pr_1()
            .py_1()
            .rounded_sm()
            .bg(theme.raised)
            .child(text)
            .children(copy)
            .child(remove);
        let line = |text: &'static str| div().text_color(theme.muted).child(text);
        let is_offline = self.gateway.is_none() || matches!(self.loading, Loading::Failed(_));
        let answer = match &question.state {
            State::Waiting if is_offline => line("There is no connection, so the answer may be lost."),
            State::Waiting => div()
                .flex()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(theme.muted)
                .child(icon_slot().child(loader(12., theme.accent)))
                .child(div().min_w_0().truncate().child("Hermes is answering"))
                .child(div().flex_none().child(elapsed(now() - question.asked_at))),
            State::Unsure => {
                line("Hermes may not have this question. If it does, its answer can still come.")
            }
            State::Missed => line("The connection was lost, and maybe the answer with it."),
            State::Failed(why) => {
                div().text_color(theme.error).child(selectable(("aside-error", key), why.clone()))
            }
            State::Answered(_) => div().children(self.side.answers.get(&key).map(|it| answer(it, theme))),
        };
        let has_words_only = matches!(question.state, State::Unsure | State::Missed | State::Failed(_));
        let reuse = has_words_only.then(|| {
            let reuse = card_button(("reuse-aside", key), "Use again").outline().xsmall();
            let reuse = reuse.tooltip("Put it into the field. It isn't asked before you press Enter.");
            let act = cx.listener(move |this, _, window, cx| this.reuse(key, window, cx));
            card_buttons().child(reuse.on_click(act))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!is_first, |it| it.pt_1())
            .child(head)
            .child(div().px_2().flex().flex_col().gap_2().child(answer).children(reuse))
    }

    /// Puts the words into the field, before what is there. A question that can still get its answer stays, too.
    fn reuse(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.side.questions.get(key) else { return };
        let (words, is_over) = (question.text.clone(), matches!(question.state, State::Failed(_)));
        if is_over {
            self.side.questions.remove(key);
        }
        let now = self.side_text(cx);
        let text = if now.trim().is_empty() { words } else { format!("{words}\n\n{now}") };
        self.side_field(window, cx).update(cx, |field, cx| field.set_value(text, window, cx));
        self.open_side(window, cx);
    }
}

/// An answer, as a reply is drawn.
fn answer(reply: &Reply, theme: Theme) -> LazyColumn {
    let parts = Rc::clone(&reply.parts);
    LazyColumn::new(reply.heights.clone(), move |index, window, cx| {
        let ReplyPart::Text { state, colors, .. } = &parts[index] else { return div().into_any_element() };
        let text = reply_text(state, colors, theme, window, cx);
        // As much as between the paragraphs of one text.
        div().w_full().when(index > 0, |it| it.pt(rems(0.75))).child(text).into_any_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_card_below_the_others_or_the_first_of_them() {
        assert_eq!(View::Card.index(0), 0);
        assert_eq!(View::Card.index(2), 2);
        assert_eq!(View::Top.index(2), 0);
    }
}
