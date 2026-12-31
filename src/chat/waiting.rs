//! Changes a message that waits in the queue. Hermes takes the new one in its place in one step, at the end of the queue,
//! or refuses since the old one has started.
//!
//! What the user wrote is in the message box until Hermes has it, and from “Save” on also on the disk, as a copy like
//! those of `resend`. If no answer comes, the draft of before is back in the box, and a card has the words. Then the app
//! asks for the same again: Hermes takes a message with the same id only once, and answers with what it did before.
//!
//! Only the last message of the queue can be changed, so that the order stays. But a change that was begun can always be
//! finished, also if others came behind the message, and after a start.

use super::{
    ChatEvent, ChatKey, ChatView,
    cards::card_button,
    guard::LOOK,
    reply,
    resend::{Bytes, Resend, Resends, SETTLED, Stage, Waiting},
    rewrite::{Editing, Target},
    with_references,
};
use crate::{
    ago::now,
    commands,
    gateway::{Gateway, Refusal},
    history::History,
    ids::{AdmissionId, SubmissionId},
    quote::Quote,
    refs::{self, Kept},
    theme::{Theme, pencil_icon},
    transcript::{Fate, Queued},
};
use anyhow::Result;
use gpui::{App, AsyncApp, Context, Div, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) const NO_FILES: &str = "Files can't be added to a waiting message.";

/// What became of a change that Hermes was asked for.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// Hermes has the new message, and calls it this.
    Taken(AdmissionId),
    /// The old one doesn't wait any more, so the new one never comes in its place.
    Over,
    /// Hermes did nothing.
    Refused(String),
    /// Hermes may have it.
    Unsure(String),
    /// Hermes knows nothing of the old one any more, so only the rows of the chat say whether it had the new one.
    Forgotten,
}

impl Outcome {
    /// If it `was_asked` before, that may have arrived, whatever is said about this time.
    fn of(result: Result<Value>, was_asked: bool) -> Self {
        let error = match result {
            Ok(receipt) => {
                return Self::Taken(AdmissionId::new(receipt["admission_id"].as_str().unwrap_or_default()));
            }
            Err(error) => error,
        };
        match error.downcast_ref::<Refusal>().filter(|it| it.is_sure()) {
            // Hermes looks for the new one first.
            Some(refusal) if refusal.message == "admission_started" => Self::Over,
            Some(refusal) if refusal.is_not_found() && was_asked => Self::Forgotten,
            Some(refusal) if !was_asked => Self::Refused(match refusal.message.as_str() {
                "queue_full" => "Too many messages wait.".into(),
                "unsupported_control" => "It can only be sent or taken out.".into(),
                _ => error.to_string(),
            }),
            _ => Self::Unsure(error.to_string()),
        }
    }

    /// If the old one `is_gone` from the queue, which hasn't the new one either, the new one never comes in its place
    /// from here on. So the rows of the chat say whether Hermes had it, also if it gives no clear answer.
    fn once_gone(self, is_gone: bool) -> Self {
        if is_gone && matches!(self, Self::Unsure(_)) { Self::Forgotten } else { self }
    }
}

impl Resend {
    fn of_change(
        (chat, title): (ChatKey, SharedString),
        id: AdmissionId,
        params: Value,
        words: &str,
        kept: &[Kept],
    ) -> Self {
        let mut message = params;
        message["submission_id"] = uuid::Uuid::new_v4().to_string().into();
        message["text"] = whole(words, kept).into();
        Self {
            chat,
            title,
            row: 0,
            last: None,
            waiting: Some(Waiting { id, is_over: false }),
            revision: None,
            message,
            files: Vec::new(),
            is_whole: true,
            is_edited: true,
            sent_at: None,
            stage: Stage::Old,
            why: None,
        }
    }

    /// The message that waits, as long as Hermes can still put this one in its place.
    pub(super) fn replaces(&self) -> Option<&AdmissionId> {
        self.waiting.as_ref().filter(|it| !it.is_over).map(|it| &it.id)
    }

    /// The change was only begun, and Hermes was never asked for it.
    pub fn is_unsaved(&self) -> bool {
        self.replaces().is_some() && self.sent_at.is_none()
    }

    /// Takes over what became of it. If the message box `has_words`, it isn't needed for a clear refusal.
    /// Returns whether it isn't needed any more.
    fn settle(&mut self, outcome: &Outcome, has_words: bool, was_asked: bool) -> bool {
        match outcome {
            Outcome::Taken(_) => return true,
            Outcome::Over | Outcome::Refused(_) if has_words => return true,
            Outcome::Over => {
                self.become_own();
                (self.stage, self.sent_at) = (Stage::Missing { is_settled: true }, None);
            }
            Outcome::Refused(why) => {
                (self.stage, self.sent_at, self.why) = (Stage::Old, None, Some(why.clone().into()));
            }
            // The app looks at once, and asks again.
            Outcome::Unsure(_) if !was_asked => self.stage = Stage::Unclear,
            // An earlier question may have arrived, however long ago that was. So this is never settled by time: the
            // words would go to the message box, and Enter would send them once more.
            Outcome::Unsure(why) => {
                (self.stage, self.why) = (Stage::Missing { is_settled: false }, Some(why.clone().into()));
            }
            Outcome::Forgotten => {
                self.become_own();
                self.stage = Stage::Unclear;
            }
        }
        false
    }

    /// It can't come in the place of another one any more, and is a message like any other from here on.
    fn become_own(&mut self) {
        self.waiting.as_mut().into_iter().for_each(|it| it.is_over = true);
    }

    /// Learns from the queue of Hermes. Returns whether that has the message.
    fn is_in(&self, pending: &Value) -> bool {
        pending.as_array().into_iter().flatten().any(|row| row["input_id"] == *self.id())
    }

    /// Whether the message that it replaces still waits there.
    fn finds_old(&self, pending: &Value) -> bool {
        let is_old = |row: &Value| self.replaces().is_some_and(|id| row["admission_id"] == **id);
        pending.as_array().into_iter().flatten().any(|row| is_old(row) && row["status"] == "queued")
    }

    /// Whether the message that it replaces is in the queue no more. One that was pushed is still there, and can wait
    /// again.
    fn misses_old(&self, pending: &Value) -> bool {
        let is_old = |row: &Value| self.replaces().is_some_and(|id| row["admission_id"] == **id);
        pending.as_array().is_some_and(|rows| !rows.iter().any(is_old))
    }
}

/// The text of a message for Hermes, with the files that it has.
fn whole(words: &str, kept: &[Kept]) -> String {
    with_references(&kept.iter().map(Kept::reference).collect::<Vec<_>>(), words.trim())
}

/// Whether the user made something else of the message, which was `before`.
fn is_changed(before: &str, words: &str, kept: &[Kept]) -> bool {
    let (files, text) = refs::split_kept(before);
    files != kept || text.trim() != words.trim()
}

/// What Hermes gets of what a waiting message answers. Without the field, it keeps what it has. So that is also right for
/// a message whose quote nobody knows here, since the queue of Hermes doesn't tell it.
fn quote_change(before: &Option<Quote>, has_dropped: bool, now: &Option<Quote>) -> Option<Value> {
    match now {
        Some(now) => Some(now.wire()),
        None => (before.is_some() || has_dropped).then_some(Value::Null),
    }
}

/// Asks for a change, with the ids that it always had. It is on the disk before.
async fn ask(
    gateway: &Arc<Gateway>,
    chat: &ChatKey,
    id: &SubmissionId,
    cx: &mut AsyncApp,
) -> (Outcome, bool) {
    let (mut message, mut was_asked) = (Value::Null, false);
    let mut typed = String::new();
    let saving = cx.update(|cx| {
        Resends::change(chat, id, cx, |copy| {
            was_asked = copy.sent_at.is_some();
            copy.sent_at.get_or_insert_with(now);
            (copy.stage, copy.why) = (Stage::Going, None);
            message = copy.message.clone();
            typed = copy.parts().1;
            message["admission_id"] = copy.replaces().map(|id| &**id).into();
        })
    });
    if saving.await.is_err() {
        let why = "It can't be saved on this computer.".to_owned();
        return (if was_asked { Outcome::Unsure(why) } else { Outcome::Refused(why) }, was_asked);
    }
    let outcome = Outcome::of(reply::submit(gateway, "prompt.replace_queued", message).await, was_asked);
    if matches!(outcome, Outcome::Taken(_)) {
        cx.update(|cx| History::add(gateway, (chat.machine.clone(), chat.profile.clone()), &typed, cx));
    }
    (outcome, was_asked)
}

fn settle(
    chat: &ChatKey,
    id: &SubmissionId,
    outcome: &Outcome,
    has_words: bool,
    was_asked: bool,
    cx: &mut App,
) {
    Resends::settle(chat, Some(id.clone()), cx, |copy| copy.settle(outcome, has_words, was_asked));
}

impl ChatView {
    /// The message of the queue that the user changes, by the name that the gateway has for it.
    pub(super) fn edited_queued(&self) -> Option<&AdmissionId> {
        self.editing.as_ref().or_else(|| self.answer_box.put_aside_edit()).and_then(Editing::waiting)
    }

    /// Whether the message box is for a change of a message in the queue right now.
    pub(super) fn is_changing_queued(&self) -> bool {
        self.editing.as_ref().is_some_and(|it| it.waiting().is_some())
    }

    /// Whether what is in the box can be saved, as far as anybody knows.
    pub(super) fn can_save_queued(&self) -> bool {
        matches!(self.transcript.fate(), Fate::Waits { .. })
    }

    /// Whether the pencil is at this message: at the last one, or at the one in the box as long as that waits.
    pub(super) fn has_pencil(&self, message: &Queued) -> bool {
        let edited = self.edited_queued();
        let is_edited = |it: &Queued| edited.is_some() && it.id.as_ref() == edited;
        let at = self.transcript.queued.iter().find(|it| is_edited(it)).or_else(|| self.transcript.last());
        at.is_some_and(|it| it.submission == message.submission && it.has_controls && !it.is_pushed)
    }

    /// The button beside a message of the queue. It stays while the message is in the box.
    pub(super) fn edit_queued_button(
        &self,
        message: &Queued,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let id = message.id.clone().filter(|_| self.has_pencil(message))?;
        let is_edited = self.edited_queued() == Some(&id);
        let is_busy = self.pushing.contains(&id) || self.cancelling.contains(&id);
        let is_free = self.editing.is_none() && self.answer_box.put_aside_edit().is_none();
        let why_not = message.why_not_changed();
        let can_edit = is_free && !is_busy && self.is_ready() && Resends::of(&self.key, cx).is_none();
        let button = Button::new(SharedString::from(format!("edit-{}", message.submission)));
        let color = if is_edited { theme.accent } else { theme.muted };
        let button = button
            .xsmall()
            .ghost()
            .icon(pencil_icon().when(why_not.is_none(), |icon| icon.text_color(color)));
        let button = button.tooltip(why_not.unwrap_or("Edit")).disabled(!can_edit || why_not.is_some());
        Some(button.on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.edit_queued(&id, window, cx);
        })))
    }

    fn edit_queued(&mut self, id: &AdmissionId, window: &mut Window, cx: &mut Context<Self>) {
        // Another one may have come behind it since the button was drawn.
        let message = self.transcript.last().filter(|it| it.id.as_ref() == Some(id));
        let Some(message) = message.filter(|it| it.can_replace) else { return };
        let (before, quote) = (message.raw.clone(), self.transcript.quote_of(&message.submission).cloned());
        let (kept, words) = refs::split_kept(&before);
        self.queue_error = None;
        let of =
            Target::Waiting { id: id.clone(), before, quote: quote.clone(), has_dropped: false, over: None };
        self.edit_waiting(of, (kept, words, quote), window, cx);
        cx.notify();
    }

    fn edit_waiting(
        &mut self,
        of: Target,
        (kept, words, quote): (Vec<Kept>, String, Option<Quote>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Target::Waiting { id, .. } = &of {
            self.transcript.start_edit(id);
        }
        self.start_editing(of, kept, words, quote, window, cx);
    }

    /// Puts a change back into the message box that wasn't saved, such as one of before a start.
    pub(super) fn resume_edit(
        &mut self,
        id: &AdmissionId,
        (kept, words): (Vec<Kept>, String),
        copy: &Resend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = self.transcript.queued.iter().find(|it| it.id.as_ref() == Some(id));
        let before = message.map(|it| it.raw.clone()).unwrap_or_default();
        let quote = message.and_then(|it| self.transcript.quote_of(&it.submission)).cloned();
        let has_dropped = copy.message.get("reply_to").is_some_and(Value::is_null);
        let now = copy.quote();
        let of = Target::Waiting { id: id.clone(), before, quote, has_dropped, over: None };
        self.edit_waiting(of, (kept, words, now), window, cx);
    }

    /// Remembers since when the message doesn't wait any more, for the button that comes then.
    pub(super) fn follow_queued_edit(&mut self) {
        let can_save = self.can_save_queued();
        if let Some(Editing { of: Target::Waiting { over, .. }, .. }) = &mut self.editing {
            if !can_save && over.is_none() {
                // It said that the message still waits.
                self.queue_error = None;
            }
            *over = if can_save { None } else { over.or_else(|| Some(Instant::now())) };
        }
    }

    /// The lines above the composer that say what the text there is for.
    pub(super) fn queued_edit_lines(&self, theme: Theme, cancel: Button, cx: &mut Context<Self>) -> Div {
        const NOT_SENT: &str = "Enter doesn't send your change.";
        let (title, about) = match self.transcript.fate() {
            _ if self.is_preparing => ("Saving…", None),
            Fate::Waits { .. } if self.gateway.is_none() => {
                ("Editing a waiting message", Some("It can be saved once Hermes is connected again."))
            }
            Fate::Waits { is_last: true } => ("Editing a waiting message", Some("Enter saves it.")),
            Fate::Waits { is_last: false } => {
                let about = "Enter saves it, and it goes to the end of the queue.";
                ("Editing a waiting message", Some(about))
            }
            Fate::Sent => ("This message was already sent", Some(NOT_SENT)),
            Fate::TakenOut => ("This message was taken out of the queue", Some(NOT_SENT)),
            Fate::Unknown => {
                let about = "Hermes may have it as it was. Enter doesn't send your change.";
                ("This message doesn't wait any more", Some(about))
            }
        };
        let is_over = !self.is_preparing && !self.can_save_queued();
        let color = if is_over { theme.warning } else { theme.muted };
        let title = div().text_color(color).child(title);
        let again = is_over.then(|| {
            let has_text = !self.composer.read(cx).value().trim().is_empty() || self.has_files();
            let again = Button::new("send-edit").outline().xsmall().label("Send as new");
            let again = again.tooltip("Send your text as another message");
            let again = again.disabled(!has_text || !self.is_ready());
            again.on_click(cx.listener(|this, _, window, cx| this.send_edit(window, cx)))
        });
        let texts = div().flex().flex_col().gap_1().child(title).children(about);
        // The button to leave is always the last one, so that nobody hits another one that came there.
        let buttons = div().flex().flex_wrap().justify_end().gap_1().ml_auto().children(again).child(cancel);
        div()
            .flex()
            // In a narrow tile, the buttons go below the texts, which have the whole width then.
            .flex_wrap()
            .items_start()
            .gap_x_2()
            .gap_y_1()
            .px_2()
            .text_xs()
            .text_color(theme.muted)
            .child(texts.flex_basis(rems(14.)).flex_grow_1().flex_shrink_1().min_w_0())
            .child(buttons)
    }

    /// Puts the changed message in the place of the one that waits.
    pub(super) fn save_queued(&mut self, words: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Editing { of: Target::Waiting { id: old, before, quote, has_dropped, .. }, .. }) =
            &self.editing
        else {
            return;
        };
        if !self.can_save_queued() || words.is_empty() && self.kept.is_empty() {
            return;
        }
        let is_same_quote = self.quote == *quote && !has_dropped;
        if is_same_quote && !is_changed(before, &words, &self.kept) {
            return self.cancel_edit(window, cx);
        }
        if let Some(why) = commands::why_no_message(&words) {
            return self.note(&words, why, cx);
        }
        let Some(gateway) = self.gateway.clone() else { return };
        let (old, chat) = (old.clone(), self.key.clone());
        let name = (chat.clone(), self.title.clone());
        let params = self.change_params(quote, *has_dropped, &self.quote);
        let copy = Resend::of_change(name, old.clone(), params, &words, &self.kept);
        let id = copy.id();
        self.transcript.set_quote(&id, self.quote.clone());
        self.transcript.start_replacing(&old, &id, copy.shown());
        self.is_preparing = true;
        self.queue_error = None;
        cx.emit(ChatEvent::Sent);
        // `ask` waits until it is saved.
        drop(Resends::start(copy, Bytes::new(), cx));
        // Hermes only takes it with it, and the user may leave the chat before.
        let subscription = self.subscription.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (outcome, was_asked) = ask(&gateway, &chat, &id, cx).await;
            drop(subscription);
            let has_words = this.update_in(cx, |this, window, cx| this.saved(&id, &outcome, window, cx));
            cx.update(|_, cx| settle(&chat, &id, &outcome, has_words.unwrap_or(false), was_asked, cx)).ok();
        })
        .detach();
        self.redraw(cx);
    }

    fn change_params(&self, before: &Option<Quote>, has_dropped: bool, now: &Option<Quote>) -> Value {
        let mut params = self.params(json!({}));
        if let Some(change) = quote_change(before, has_dropped, now) {
            params["reply_to"] = change;
        }
        params
    }

    /// Shows what became of the change. Returns whether its words are still in the message box.
    fn saved(
        &mut self,
        id: &SubmissionId,
        outcome: &Outcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_changing_queued() {
            // The chat was left.
            return false;
        }
        self.is_preparing = false;
        self.show_outcome(id, outcome, cx);
        if let Outcome::Refused(why) = outcome {
            self.queue_error = Some(format!("Can't change the message. It waits as it was. {why}").into());
            if self.gateway.as_ref().is_some_and(|it| !it.has_replies()) {
                self.quote = None;
            }
        }
        let has_words = matches!(outcome, Outcome::Over | Outcome::Refused(_));
        if !has_words {
            self.close_edit(window, cx);
        }
        self.redraw(cx);
        has_words
    }

    fn show_outcome(&mut self, id: &SubmissionId, outcome: &Outcome, cx: &mut Context<Self>) {
        match outcome {
            Outcome::Taken(admission) => {
                let changes = self.transcript.replaced(id, admission);
                self.changed(changes, cx);
            }
            Outcome::Over => self.transcript.not_replaced(true),
            Outcome::Refused(_) => self.transcript.not_replaced(false),
            Outcome::Unsure(_) | Outcome::Forgotten => {}
        }
    }

    /// Sends the text as a message of its own, since the one that it was for doesn't wait any more. Only a click that
    /// was meant for it does this.
    fn send_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let words = self.composer.read(cx).value().trim().to_owned();
        let since = match &self.editing {
            Some(Editing { of: Target::Waiting { over, .. }, .. }) => *over,
            _ => None,
        };
        let is_meant = since.is_some_and(|since| since.elapsed() >= LOOK) && !self.can_save_queued();
        if !is_meant || !self.is_ready() || words.is_empty() && self.kept.is_empty() {
            return;
        }
        if let Some(why) = commands::why_no_message(&words) {
            return self.note(&words, why, cx);
        }
        let (kept, quote) = (std::mem::take(&mut self.kept), self.quote.take());
        self.close_edit(window, cx);
        self.transcript.end_edit();
        cx.emit(ChatEvent::Sent);
        // The draft isn't a part of this.
        let files = (std::mem::take(&mut self.attachments), std::mem::replace(&mut self.kept, kept));
        let draft = std::mem::replace(&mut self.quote, quote);
        self.send(words, window, cx);
        (self.attachments, self.kept) = files;
        self.quote = draft;
    }

    /// Finds out what became of a change that the app has a copy of, from the snapshot of the chat.
    pub(super) fn look_after_change(&mut self, copy: &Resend, snapshot: &Value, cx: &mut Context<Self>) {
        let pending = &snapshot["pending"];
        if copy.is_in(pending) {
            return Resends::end(&self.key, &copy.id(), cx);
        }
        if copy.sent_at.is_some() {
            return self.ask_again(copy.misses_old(pending), cx);
        }
        let outcome = if copy.finds_old(pending) { None } else { Some(Outcome::Over) };
        Resends::settle(&self.key, Some(copy.id()), cx, |copy| match outcome {
            Some(outcome) => copy.settle(&outcome, false, false),
            None => {
                copy.stage = Stage::Old;
                false
            }
        });
    }

    /// Asks for the same change once more, which can't happen twice. The old message `is_gone` if the queue, as it was
    /// read just now, has neither of the two.
    fn ask_again(&mut self, is_gone: bool, cx: &mut Context<Self>) {
        let copy = Resends::of(&self.key, cx).filter(|it| it.stage != Stage::Going).cloned();
        let (Some(copy), Some(gateway)) = (copy, self.gateway.clone()) else { return };
        let Some(old) = copy.replaces() else { return };
        let (chat, id) = (self.key.clone(), copy.id());
        self.transcript.set_quote(&id, copy.quote());
        self.transcript.start_replacing(old, &id, copy.shown());
        self.looking = None;
        let subscription = self.subscription.clone();
        cx.spawn(async move |this, cx| {
            let (outcome, was_asked) = ask(&gateway, &chat, &id, cx).await;
            let outcome = outcome.once_gone(is_gone);
            drop(subscription);
            this.update(cx, |this, cx| this.show_outcome(&id, &outcome, cx)).ok();
            cx.update(|cx| settle(&chat, &id, &outcome, false, was_asked, cx));
            this.update(cx, |this, cx| this.look_later(cx)).ok();
        })
        .detach();
        self.redraw(cx);
    }

    /// Looks again after a while, as long as it isn't sure whether the message arrived.
    fn look_later(&mut self, cx: &mut Context<Self>) {
        let stage = Resends::of(&self.key, cx).map(|it| it.stage);
        if stage == Some(Stage::Missing { is_settled: false }) {
            self.looking = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs_f64(SETTLED)).await;
                this.update(cx, |this, cx| this.open(cx)).ok();
            }));
        }
        cx.emit(ChatEvent::Changed);
        self.redraw(cx);
    }

    /// Takes the copy away once the queue of Hermes has the message, although no answer said so.
    pub(super) fn change_arrived(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_some() || !self.transcript.has_new() {
            return;
        }
        if let Some(copy) = Resends::of(&self.key, cx).filter(|it| it.replaces().is_some()) {
            let id = copy.id();
            Resends::end(&self.key, &id, cx);
        }
    }

    /// Forgets which message was changed, once nothing is left of that.
    pub(super) fn forget_change(&mut self, cx: &App) {
        if self.edited_queued().is_none() && Resends::of(&self.key, cx).is_none() {
            self.transcript.end_edit();
        }
    }

    /// Puts a change that wasn't saved on the disk, since the message box goes away.
    pub(super) fn keep_edit(&self, cx: &mut App) {
        if let Some(copy) = self.begun_edit(cx) {
            drop(Resends::start(copy, Bytes::new(), cx));
        }
    }

    pub fn has_begun_edit(&self, cx: &App) -> bool {
        self.begun_edit(cx).is_some()
    }

    /// A change that only the message box has.
    fn begun_edit(&self, cx: &App) -> Option<Resend> {
        let id = self.edited_queued().filter(|_| Resends::of(&self.key, cx).is_none())?;
        let box_has = || (self.composer.read(cx).value().to_string(), self.kept.clone(), self.quote.clone());
        let (words, kept, now) = self.answer_box.put_aside_words().unwrap_or_else(box_has);
        let editing = self.editing.as_ref().or_else(|| self.answer_box.put_aside_edit());
        let Some(Target::Waiting { before, quote, has_dropped, .. }) = editing.map(|it| &it.of) else {
            return None;
        };
        let is_same = now == *quote && !has_dropped && !is_changed(before, &words, &kept);
        if words.trim().is_empty() || is_same {
            return None;
        }
        let name = (self.key.clone(), self.title.clone());
        let params = self.change_params(quote, *has_dropped, &now);
        Some(Resend::of_change(name, id.to_owned(), params, &words, &kept))
    }

    /// What the card says about a change that may not have arrived, or didn't, and its button for that.
    pub(super) fn unsent_change(
        &self,
        copy: &Resend,
        cx: &mut Context<Self>,
    ) -> (&'static str, &'static str, Button) {
        if copy.replaces().is_none() {
            let about = "The message doesn't wait any more, so Hermes has it as it was, or not at all. You can send \
                         your text as a new message. If you dismiss this, it goes back to the box below.";
            let send = card_button("send-again", "Send as new").on_click(cx.listener(|this, _, _, cx| {
                this.send_copy(cx);
            }));
            return ("Your change wasn't saved", about, send);
        }
        let about = "Hermes may have it, and trying again can't send it twice. You can dismiss this once Hermes says \
                     that it doesn't have it.";
        let again = card_button("send-again", "Try again");
        let again = again.on_click(cx.listener(|this, _, _, cx| this.ask_again(false, cx)));
        ("Your change may not have arrived", about, again)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::resend::Found;
    use anyhow::anyhow;

    fn copy(words: &str) -> Resend {
        let chat = ChatKey { machine: "m".into(), profile: "p".into(), id: "c".into() };
        let params = json!({"session_id": "c", "profile": "p"});
        Resend::of_change((chat, "Roof".into()), "old".into(), params, words, &[])
    }

    fn sent(words: &str) -> Resend {
        Resend { sent_at: Some(1000.), stage: Stage::Going, ..copy(words) }
    }

    fn refusal(code: i64, message: &str) -> anyhow::Error {
        Refusal { code, message: message.into(), data: Value::Null }.into()
    }

    /// The app ends, and starts again.
    fn restarted(copy: &Resend) -> Resend {
        serde_json::from_str(&serde_json::to_string(copy).unwrap()).unwrap()
    }

    /// Hermes keeps what it has if the field isn't there, and forgets it with `null`.
    #[test]
    fn says_only_what_is_known_of_the_quote() {
        let quote = json!({"author": "user", "excerpt": "One", "message_id": "m", "row_id": 1});
        let some = Quote::parse(&quote);
        assert_eq!(quote_change(&some, false, &some), Some(quote.clone()));
        assert_eq!(quote_change(&None, false, &some), Some(quote));
        assert_eq!(quote_change(&some, false, &None), Some(Value::Null));
        // It was taken away before the app ended.
        assert_eq!(quote_change(&None, true, &None), Some(Value::Null));
        assert_eq!(quote_change(&None, false, &None), None);
    }

    #[test]
    fn knows_what_hermes_did() {
        let of = |error, was_asked| Outcome::of(Err(error), was_asked);
        assert_eq!(Outcome::of(Ok(json!({"admission_id": "a"})), false), Outcome::Taken("a".into()));
        for was_asked in [false, true] {
            assert_eq!(of(refusal(4001, "admission_started"), was_asked), Outcome::Over);
            // Its disk failed, or no answer came. It may have been done.
            for error in [refusal(5010, "storage_unavailable"), anyhow!("The connection was lost.")] {
                assert!(matches!(of(error, was_asked), Outcome::Unsure(_)));
            }
        }
        for message in ["unsupported_control", "queue_full", "admission_conflict", "not_found"] {
            assert!(matches!(of(refusal(4001, message), false), Outcome::Refused(_)));
        }
        // What was asked before may have arrived, whatever is said about this time.
        assert!(matches!(of(refusal(4001, "queue_full"), true), Outcome::Unsure(_)));
        assert_eq!(of(refusal(4001, "not_found"), true), Outcome::Forgotten);
    }

    #[test]
    fn only_a_changed_message_goes_out() {
        let before = "@file:/a.txt\n\nRead it";
        let (kept, words) = refs::split_kept(before);
        assert!(!is_changed(before, &words, &kept) && !is_changed(before, " Read it\n", &kept));
        assert!(is_changed(before, "Read them", &kept));
        assert!(is_changed(before, "Read it", &[]), "a file was taken out");
        assert_eq!(whole(" Read them ", &kept), "@file:/a.txt\n\nRead them");
    }

    #[test]
    fn the_copy_goes_only_once_the_words_are_elsewhere() {
        let settle = |outcome, has_words, was_asked| {
            let mut copy = sent("New");
            (copy.settle(&outcome, has_words, was_asked), copy)
        };
        assert!(settle(Outcome::Taken("a".into()), false, false).0);
        // They are in the message box.
        assert!(settle(Outcome::Over, true, false).0);
        assert!(settle(Outcome::Refused("no".into()), true, false).0);
        // The chat was left meanwhile.
        let (is_done, over) = settle(Outcome::Over, false, false);
        assert!(!is_done && over.replaces().is_none() && over.mark() == Some("Not sent"));
        let (is_done, refused) = settle(Outcome::Refused("no".into()), false, false);
        assert!(!is_done && refused.is_unsaved() && refused.mark() == Some("Not sent"));
        // The app asks again first.
        let unsure = || Outcome::Unsure("lost".into());
        assert_eq!(settle(unsure(), false, false).1.stage, Stage::Unclear);
        // Time says nothing about what Hermes has, so the words can't be sent as another message.
        let late = settle(unsure(), false, true).1;
        assert_eq!((late.stage, late.mark()), (Stage::Missing { is_settled: false }, Some("Not sent?")));
        // Only the rows can say what became of it.
        let (is_done, forgotten) = settle(unsure().once_gone(true), false, true);
        assert!(!is_done && forgotten.replaces().is_none() && forgotten.stage == Stage::Unclear);
        assert!(forgotten.sent_at.is_some());
    }

    #[test]
    fn finds_both_messages_in_the_queue() {
        let it = sent("New");
        let row = |id: &str, input: &str, status: &str| json!([{"admission_id": id, "input_id": input, "status": status}]);
        assert!(it.is_in(&row("new", &it.id(), "started")) && !it.is_in(&row("old", "app-old", "queued")));
        assert!(it.finds_old(&row("old", "app-old", "queued")));
        assert!(!it.finds_old(&row("old", "app-old", "started")) && !it.finds_old(&Value::Null));
        // It isn't gone while a turn has it, since it can come back, nor if Hermes says nothing of its queue.
        assert!(it.misses_old(&json!([])) && it.misses_old(&row("other", "app-other", "queued")));
        assert!(!it.misses_old(&row("old", "app-old", "started")) && !it.misses_old(&Value::Null));
    }

    #[test]
    fn the_same_words_in_an_earlier_message_are_not_this_one() {
        let it = sent("Yes");
        let row = |id: &str| json!({"role": "user", "row_id": 5, "text": "Yes", "display_metadata": {"submission_id": id}});
        assert_eq!(it.look(&[row("other")]), None);
        assert_eq!(it.look(&[row("other"), row(&it.id())]), Some(Found::New));
    }

    #[test]
    fn copies_of_earlier_versions_can_be_read() {
        let mut saved = serde_json::to_value(sent("New")).unwrap();
        assert!(saved["waiting"].is_object());
        saved.as_object_mut().unwrap().remove("waiting");
        assert_eq!(serde_json::from_value::<Resend>(saved).unwrap().waiting, None);
    }

    /// The queue of Hermes as in `session_queued_controls.py`.
    struct Hermes {
        old: &'static str,
        /// What it took, by the id of the app. More than one would be paid twice.
        new: Vec<String>,
        /// It works at once on what it has, so that this is soon in the rows of the chat only.
        is_quick: bool,
    }

    impl Hermes {
        fn replace(&mut self, message: &Value) -> Result<Value> {
            let id = message["submission_id"].as_str().unwrap();
            if !self.new.iter().any(|it| it == id) {
                if self.old != "queued" {
                    return Err(refusal(4001, "admission_started"));
                }
                self.old = "cancelled";
                self.new.push(id.into());
            }
            Ok(json!({"admission_id": "new"}))
        }

        fn pending(&self) -> Value {
            let new =
                self.new.iter().map(|id| json!({"admission_id": "new", "input_id": id, "status": "queued"}));
            let old = json!({"admission_id": "old", "input_id": "app-old", "status": self.old});
            let is_there = |row: &Value| match self.is_quick {
                true => row["admission_id"] == "old" && self.old == "queued",
                false => row["admission_id"] == "new" || self.old != "cancelled",
            };
            new.chain([old]).filter(is_there).collect()
        }

        fn rows(&self) -> Vec<Value> {
            let row = |id| json!({"role": "user", "row_id": 5, "text": "New", "display_metadata": {"submission_id": id}});
            self.new.iter().filter(|_| self.is_quick).map(row).collect()
        }
    }

    /// What happens to one question of the app.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Way {
        Answered,
        /// Hermes has it, but the answer is lost.
        AnswerLost,
        /// It never arrives.
        Lost,
        /// The answer is lost, and Hermes gets it only after the next question.
        Late,
    }

    /// Goes through all ways in which questions can be lost or late, while the old message starts and the app ends.
    #[test]
    fn the_words_are_always_somewhere_and_go_out_once() {
        const WAYS: [Way; 4] = [Way::Answered, Way::AnswerLost, Way::Lost, Way::Late];
        let ways = WAYS.into_iter().flat_map(|a| WAYS.into_iter().flat_map(move |b| WAYS.map(|c| [a, b, c])));
        for ways in ways {
            // Before which question the old one starts, and after which one the app ends.
            for (at, is_quick) in (0..16).flat_map(|at| [(at, false), (at, true)]) {
                let (starts, ends) = (at / 4, at % 4);
                let what = format!("{ways:?}, starts {starts}, ends {ends}, quick {is_quick}");
                let mut hermes = Hermes { old: "queued", new: Vec::new(), is_quick };
                let mut late: Option<Value> = None;
                let mut disk = Some(copy("New"));
                for (turn, way) in ways.into_iter().enumerate() {
                    if turn == starts && hermes.old == "queued" {
                        hermes.old = "started";
                    }
                    let Some(mut it) = disk.clone() else { break };
                    // From the second time on, the app has the chat first.
                    if turn > 0 && it.is_in(&hermes.pending()) {
                        break;
                    }
                    if it.replaces().is_none() {
                        break;
                    }
                    let was_asked = it.sent_at.is_some();
                    let is_gone = turn > 0 && it.misses_old(&hermes.pending());
                    it.sent_at.get_or_insert(1000.);
                    // It is on the disk before it goes out.
                    let saved = restarted(&it);
                    let earlier = late.take();
                    let result = match way {
                        Way::Answered => hermes.replace(&it.message),
                        Way::AnswerLost => hermes.replace(&it.message).and(Err(anyhow!("lost"))),
                        Way::Lost => Err(anyhow!("lost")),
                        Way::Late => {
                            late = Some(it.message.clone());
                            Err(anyhow!("lost"))
                        }
                    };
                    if let Some(message) = earlier {
                        hermes.replace(&message).ok();
                    }
                    if turn == ends {
                        disk = Some(saved);
                        continue;
                    }
                    let outcome = Outcome::of(result, was_asked).once_gone(is_gone);
                    let has_words = turn == 0 && matches!(outcome, Outcome::Over | Outcome::Refused(_));
                    let time = 1000. + 100. * turn as f64;
                    let mut is_done = it.settle(&outcome, has_words, was_asked);
                    if !is_done && it.replaces().is_none() && it.stage == Stage::Unclear {
                        let found = it.look(&hermes.rows()).unwrap_or(Found::Neither);
                        is_done = it.is_in(&hermes.pending()) || it.found(found, None, time);
                    }
                    assert!(!is_done || has_words || hermes.new.len() == 1, "{what}: the words are lost");
                    // Only what never arrives can be sent as a new message, or be dismissed, which puts it into the
                    // box, where Enter sends it as one.
                    let can_dismiss = it.stage == Stage::Missing { is_settled: true };
                    let is_offered = !is_done && (it.replaces().is_none() || can_dismiss);
                    assert!(
                        !is_offered || hermes.new.is_empty() && hermes.old != "queued",
                        "{what}: sent twice"
                    );
                    disk = (!is_done).then(|| restarted(&it));
                }
                if let Some(message) = late {
                    hermes.replace(&message).ok();
                }
                assert!(hermes.new.len() <= 1, "{what}: sent twice");
                // With the old one started, the new one never comes from here on.
                assert!(hermes.old != "started" || hermes.new.is_empty(), "{what}: both");
            }
        }
    }
}
