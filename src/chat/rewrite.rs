//! Changes the last message of the user, or sends it again. Hermes first forgets it, with all that came
//! after it, and then gets the message like any other. `resend` has what the user wrote meanwhile.

use super::{
    ChatEvent, ChatKey, ChatView, IMAGE_QUESTION, UnsentCard, Upload,
    cards::card_button,
    dictate::Meant,
    model::mutate,
    read::{newest_page, read_page},
    reply,
    resend::{Bytes, File, Found, Resend, Resends, SETTLED, Stage},
    send::Source,
    with_references,
};
use crate::{
    ago::now,
    api::Session,
    attachment::Attachment,
    commands,
    gateway::{Gateway, Refusal, is_refused},
    history::History,
    ids::{AdmissionId, ChatId, ProfileId, SubmissionId},
    quote::Quote,
    refs::{self, Kept},
    store,
    theme::{Theme, pencil_icon, retry_icon},
    transcript::{self, Phase},
};
use anyhow::{Result, anyhow, bail};
use gpui::{
    AnyElement, AsyncApp, ClipboardItem, Context, Div, SharedString, WeakEntity, Window, div, prelude::*,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::MoveToEnd,
};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// The gateway takes no larger picture.
const MAX_PICTURE: u64 = 25 * 1024 * 1024;

/// The message that the user changes now.
pub(super) struct Editing {
    pub of: Target,
    /// What was in the composer before, which comes back after this.
    pub draft: SharedString,
    pub attachments: Vec<Attachment>,
    pub kept: Vec<Kept>,
    pub quote: Option<Quote>,
}

/// Which message that is.
pub(super) enum Target {
    /// The last one of the chat.
    Last {
        row: i64,
        /// The last row that the chat had when the user began, unless the user knows that it has more now.
        last: Option<i64>,
    },
    /// One of the queue. See `waiting.rs`.
    Waiting {
        /// What the gateway calls it.
        id: AdmissionId,
        /// Its text, as Hermes has it.
        before: String,
        /// What it answers, if this app knows that.
        quote: Option<Quote>,
        /// The user has taken away what it answers, whatever that is.
        has_dropped: bool,
        /// Since when it doesn't wait any more.
        over: Option<Instant>,
    },
}

impl Editing {
    pub(super) fn into_draft(self) -> (SharedString, Vec<Attachment>, Option<Quote>) {
        (self.draft, self.attachments, self.quote)
    }

    /// The message of the queue that it is for.
    pub(super) fn waiting(&self) -> Option<&AdmissionId> {
        match &self.of {
            Target::Waiting { id, .. } => Some(id),
            Target::Last { .. } => None,
        }
    }

    /// What words are for that the user says now.
    pub(super) fn meant(&self) -> Meant {
        match &self.of {
            Target::Last { row, .. } => Meant::Rewrite(*row),
            Target::Waiting { id, .. } => Meant::Change(id.clone()),
        }
    }

    fn row(&self) -> Option<i64> {
        match self.of {
            Target::Last { row, .. } => Some(row),
            Target::Waiting { .. } => None,
        }
    }
}

/// What the user made of the message, or what it was.
#[derive(Clone)]
struct Edited {
    words: String,
    /// The files that Hermes has, and those that are new.
    kept: Vec<Kept>,
    attachments: Vec<Attachment>,
    quote: Option<Quote>,
}

/// The last message of the user, as Hermes has it.
struct Stored {
    row: i64,
    files: Vec<Kept>,
    words: String,
    /// What it answers.
    quote: Option<Quote>,
    /// The message and all that came after it.
    rows: Vec<Value>,
}

/// A message that can go out as soon as Hermes has forgotten the one before it.
struct Ready {
    copy: Resend,
    attachments: Vec<Attachment>,
    /// How the chat shows it.
    shown: String,
}

/// What became of the last message.
enum Rewound {
    Forgotten(Box<Ready>),
    /// It is still there. If the user changed it, the new one comes with it.
    Refused(anyhow::Error, Option<Box<Ready>>),
    Unclear,
}

/// What the message has to be. Another app may have written in the chat meanwhile.
enum Expected {
    /// The one that the user has changed, with nothing new after it.
    Row {
        row: i64,
        last: Option<i64>,
    },
    Words(String),
    /// The one of a turn that failed, with nothing after it that isn't of this turn. An answer would be lost.
    Failed {
        row: Option<i64>,
        rows: Vec<i64>,
        words: String,
    },
}

impl Expected {
    fn fits(&self, stored: &Stored) -> bool {
        // Hermes stores a question for images that came without words.
        let words = |text: &str| if text == IMAGE_QUESTION { String::new() } else { text.to_owned() };
        match self {
            Self::Row { row, last } => {
                *row == stored.row && (last.is_none() || *last == transcript::last_row(&stored.rows))
            }
            Self::Words(text) => words(text) == words(&stored.words),
            Self::Failed { row, rows, words: text } => {
                row.map_or(words(text) == words(&stored.words), |row| row == stored.row)
                    && transcript::has_only_failed(&stored.rows, rows)
            }
        }
    }
}

impl ChatView {
    /// Whether Hermes can forget the last message now.
    pub(super) fn can_rewrite(&self, cx: &gpui::App) -> bool {
        let chat = &self.transcript;
        let is_free = chat.phase == Phase::Idle && chat.queued.is_empty() && chat.lost.is_none();
        // First the user decides about the message that is still here.
        let has_other = Resends::of(&self.key, cx).is_some_and(|it| it.stage != Stage::Old);
        let is_own = self.is_instruction() == Some(false);
        is_free && is_own && !has_other && self.is_ready() && self.editing.is_none() && !self.key.is_new()
    }

    /// The buttons next to the last message, which show up when the pointer is there.
    pub(super) fn rewrite_buttons(&self, index: usize, cx: &mut Context<Self>) -> Option<[Button; 2]> {
        if self.transcript.last_question().is_none_or(|(last, _)| last != index) || !self.can_rewrite(cx) {
            return None;
        }
        let edit = Button::new("edit").icon(pencil_icon()).tooltip("Edit");
        let retry = Button::new("again").icon(retry_icon()).tooltip("Send again");
        let edit = edit.on_click(cx.listener(|this, _, window, cx| this.edit_last(window, cx)));
        let retry = retry.on_click(cx.listener(|this, _, window, cx| {
            if let Some(expected) = this.expected(cx) {
                this.replace_last(expected, None, window, cx);
            }
        }));
        Some([edit, retry].map(|button| button.ghost().xsmall()))
    }

    /// Whether the message box is for a change of the last message.
    pub(super) fn is_changing_last(&self) -> bool {
        self.editing.as_ref().is_some_and(|it| it.row().is_some())
    }

    /// The line above the composer that says what the text there is for.
    pub(super) fn editing_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        self.editing.as_ref()?;
        let cancel = Button::new("cancel-edit").ghost().xsmall().label("Cancel").disabled(self.is_preparing);
        let cancel = cancel.on_click(cx.listener(|this, _, window, cx| this.cancel_edit(window, cx)));
        if self.is_changing_queued() {
            return Some(self.queued_edit_lines(theme, cancel, cx));
        }
        let line = div().flex().items_center().justify_between().gap_2().px_2().text_xs();
        Some(line.text_color(theme.muted).child("Editing your last message").child(cancel))
    }

    fn expected(&self, cx: &gpui::App) -> Option<Expected> {
        let (_, text) = self.transcript.last_question().filter(|_| self.can_rewrite(cx))?;
        Some(Expected::Words(refs::split_message(text).1))
    }

    /// Puts the last message into the composer.
    fn edit_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(expected), Some(gateway)) = (self.expected(cx), self.gateway.clone()) else { return };
        self.start_rewriting(cx);
        let params = self.params(json!({}));
        cx.spawn_in(window, async move |this, cx| {
            let stored = read_stored(&gateway, params, &expected).await;
            this.update_in(cx, |this, window, cx| {
                this.is_preparing = false;
                match stored {
                    Ok(stored) => {
                        let last = transcript::last_row(&stored.rows);
                        let of = Target::Last { row: stored.row, last };
                        this.start_editing(of, stored.files, stored.words, stored.quote, window, cx);
                    }
                    Err(error) => this.rewrite_error = Some(reason(&error).into()),
                }
                this.redraw(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn start_editing(
        &mut self,
        of: Target,
        files: Vec<Kept>,
        words: String,
        quote: Option<Quote>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The edit is a message, and what was typed as an answer waits behind it like a draft.
        self.leave_answer(window, cx);
        let draft = self.composer.read(cx).value();
        let attachments = std::mem::take(&mut self.attachments);
        let kept = std::mem::replace(&mut self.kept, files);
        let quote = std::mem::replace(&mut self.quote, quote);
        self.editing = Some(Editing { of, draft, attachments, kept, quote });
        self.set_draft(words.into(), window, cx);
        self.focus(window, cx);
        window.dispatch_action(Box::new(MoveToEnd), cx);
    }

    pub(super) fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_preparing {
            return;
        }
        let Some(row) = self.editing.as_ref().map(Editing::row) else { return };
        let copy = Resends::of(&self.key, cx).filter(|it| it.is_edited && Some(it.row) == row);
        let (id, revision) = (copy.map(|it| it.id()), self.model.revision);
        Resends::settle(&self.key, id, cx, |copy| copy.cancel(revision));
        self.rewrite_error = None;
        self.close_edit(window, cx);
        self.forget_change(cx);
        self.focus(window, cx);
        self.redraw(cx);
    }

    /// Puts what was in the composer before in the place of the edit.
    pub(super) fn close_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Editing { draft, attachments, kept, quote, .. }) = self.editing.take() else { return };
        (self.attachments, self.kept, self.quote) = (attachments, kept, quote);
        self.attach_error = None;
        self.answer_box.edit_ended();
        self.set_draft(draft, window, cx);
    }

    /// Sends the changed message instead of the old one.
    pub(super) fn finish_edit(&mut self, words: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Editing { of: Target::Last { row, last }, .. }) = self.editing {
            let (kept, attachments, quote) =
                (self.kept.clone(), self.attachments.clone(), self.quote.clone());
            let edited = Edited { words, kept, attachments, quote };
            self.replace_last(Expected::Row { row, last }, Some(edited), window, cx);
        }
    }

    /// Sends the message of the turn that failed again, once.
    pub(super) fn retry_failed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let failure = self.transcript.open_failure().filter(|(_, failure)| failure.can_retry());
        let Some(turn) = failure.map(|(_, failure)| failure.turn.clone()) else { return };
        let Some(Expected::Words(words)) = self.expected(cx) else { return };
        let expected = Expected::Failed { row: turn.row, rows: turn.rows, words };
        self.replace_last(expected, None, window, cx);
    }

    /// Asks for the rest of a reply that was cut off.
    pub(super) fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_rewrite(cx) {
            return;
        }
        cx.emit(ChatEvent::Sent);
        // What the user was writing isn't a part of this.
        let (attachments, kept) = (std::mem::take(&mut self.attachments), std::mem::take(&mut self.kept));
        let quote = self.quote.take();
        self.send_message("Continue".into(), Source::App, window, cx);
        (self.attachments, self.kept, self.quote) = (attachments, kept, quote);
    }

    /// Makes Hermes forget the last message, and then sends what the user made of it, or the same again.
    fn replace_last(
        &mut self,
        expected: Expected,
        edited: Option<Edited>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(gateway), Some(session)) = (self.gateway.clone(), self.session.clone()) else { return };
        // Hermes only takes the message with it, and the user may leave the chat before that is sent.
        let subscription = self.subscription.clone();
        let chat = self.key.clone();
        let is_edited = edited.is_some();
        cx.emit(ChatEvent::Sent);
        // Hermes may still do what it was asked before, if there was no answer.
        let earlier = Resends::of(&chat, cx).filter(|it| !it.is_over(self.model.revision));
        let earlier = earlier.and_then(|it| it.revision);
        self.start_rewriting(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = rewind(&this, &gateway, &session, &expected, edited, cx).await;
            let is_left = this.read_with(cx, |this, _| this.subscription.is_none()).unwrap_or(true);
            let ready = match result {
                Rewound::Forgotten(ready) => ready,
                Rewound::Refused(error, ready) => {
                    cx.update(|_, cx| match ready.filter(|_| is_left) {
                        // Nobody shows what the user changed any more.
                        Some(mut ready) => {
                            ready.copy.refused(earlier, false);
                            let bytes = ready.bytes();
                            drop(Resends::start(ready.copy, bytes, cx));
                        }
                        None => Resends::refused(&chat, earlier, cx),
                    })
                    .ok();
                    this.update(cx, |this, cx| {
                        this.is_preparing = false;
                        let what = if is_edited { "The message is still the old one." } else { NOT_AGAIN };
                        this.rewrite_error = Some(format!("{what} {}", reason(&error)).into());
                        if let Some(Editing { of: Target::Last { last, .. }, .. }) = &mut this.editing {
                            // The user sees now what is new, and can still send it.
                            *last = None;
                        }
                        this.redraw(cx);
                        // Somebody else may have written, so look at what is true now.
                        this.open(cx);
                    })
                    .ok();
                    return;
                }
                Rewound::Unclear => {
                    // The next rows say what is true.
                    cx.update(|_, cx| Resends::doubt(&chat, cx)).ok();
                    this.update(cx, |this, cx| {
                        this.is_preparing = false;
                        this.has_no_answer = true;
                        this.redraw(cx);
                        this.open(cx);
                    })
                    .ok();
                    return;
                }
            };
            let Ready { copy, attachments, shown } = *ready;
            let (id, quote) = (copy.id(), copy.quote());
            this.update_in(cx, |this, window, cx| {
                this.is_preparing = false;
                // If the chat was left, the next rows show the message.
                if !is_left {
                    this.transcript.rewind();
                    this.files.update(cx, |files, _| attachments.iter().for_each(|it| files.add_own(it)));
                    this.show_sending(&id, shown, quote, cx);
                }
                this.close_edit(window, cx);
                this.redraw(cx);
            })
            .ok();
            let result = deliver(&gateway, &chat, &id, cx).await;
            drop(subscription);
            this.update(cx, |this, cx| this.delivered(&id, result, cx)).ok();
        })
        .detach();
    }

    /// Shows a message that goes out as the last one of the chat.
    fn show_sending(
        &mut self,
        id: &SubmissionId,
        shown: String,
        quote: Option<Quote>,
        cx: &mut Context<Self>,
    ) {
        self.transcript.set_quote(id, quote);
        self.transcript.send(id, shown, now());
        self.shown = None;
        let count = self.transcript.entries().len();
        self.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        self.changed(Vec::new(), cx);
    }

    fn delivered(&mut self, id: &SubmissionId, result: Result<Value>, cx: &mut Context<Self>) {
        let changes = match result {
            Ok(receipt) => {
                let given = AdmissionId::new(receipt["admission_id"].as_str().unwrap_or_default());
                self.transcript.accepted(id, &given)
            }
            // The next rows say what is true, and until then it isn't clear.
            Err(error) => {
                let text = format!("Your message may not have been sent. {}", reason(&error));
                self.transcript.send_failed(id, text)
            }
        };
        self.changed(changes, cx);
    }

    /// Looks for what became of the message that the app has a copy of. `snapshot` was read before the rows.
    pub(super) fn look_after(&mut self, snapshot: &Value, cx: &mut Context<Self>) {
        let copy = Resends::of(&self.key, cx).filter(|it| it.stage != Stage::Going).cloned();
        let (Some(copy), Some(gateway)) = (copy, self.gateway.clone()) else { return };
        if copy.replaces().is_some() {
            return self.look_after_change(&copy, snapshot, cx);
        }
        // Hermes was only asked to change another message to this one, and didn't.
        let is_only_here = copy.waiting.is_some() && copy.sent_at.is_none();
        let pending = snapshot["pending"].as_array().into_iter().flatten();
        let is_waiting = pending.into_iter().any(|row| row["input_id"] == *copy.id());
        let (revision, asked_at) = (self.model.revision, now());
        let mut params = newest_page(self.params(json!({})));
        self.looking = Some(cx.spawn(async move |this, cx| {
            let found = loop {
                if is_waiting {
                    break Found::New;
                }
                if is_only_here {
                    break Found::Neither;
                }
                // Without an answer, the next connection asks again.
                let Ok(page) = read_page(&gateway, params.clone()).await else { return };
                match (copy.look(&page.rows), page.older) {
                    (Some(found), _) => break found,
                    (None, Some(cursor)) => params["cursor"] = cursor.into(),
                    (None, None) => break Found::Neither,
                }
            };
            this.update(cx, |this, cx| this.found(&copy.id(), found, revision, asked_at, cx)).ok();
        }));
    }

    fn found(
        &mut self,
        id: &SubmissionId,
        found: Found,
        revision: Option<u64>,
        asked_at: f64,
        cx: &mut Context<Self>,
    ) {
        let (mut is_done, mut was_missing) = (false, false);
        let is_editing = self.editing.is_some();
        let change = |copy: &mut Resend| {
            // What the user changed is in the message box already.
            let is_there = |copy: &Resend| copy.stage == Stage::Old && is_editing && copy.is_over(revision);
            was_missing = matches!(copy.stage, Stage::Missing { .. });
            is_done = copy.stage != Stage::Going && copy.found(found, revision, asked_at) || is_there(copy);
        };
        drop(Resends::change(&self.key, id, cx, change));
        if is_done {
            Resends::end(&self.key, id, cx);
        }
        if found == Found::Neither {
            // The card says it now.
            self.rewrite_error = None;
            if !was_missing {
                // The edit that the user got back is over, and the message has to go back once more.
                self.taken_back = None;
            }
        }
        if std::mem::take(&mut self.has_no_answer) && found == Found::Old {
            let what = if is_editing { "The message is still the old one" } else { "Nothing was sent again" };
            self.rewrite_error = Some(format!("{what}, since Hermes didn't answer.").into());
        }
        if let Some(copy) = Resends::of(&self.key, cx)
            && copy.stage == (Stage::Missing { is_settled: false })
        {
            // Until then, it can still arrive.
            self.looking = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs_f64(SETTLED)).await;
                this.update(cx, |this, cx| this.open(cx)).ok();
            }));
        }
        cx.emit(ChatEvent::Changed);
        self.redraw(cx);
    }

    /// Hermes doesn't have the chat any more, so the message can't go there.
    pub(super) fn chat_is_gone(&mut self, cx: &mut Context<Self>) {
        let copy = Resends::of(&self.key, cx).filter(|it| !matches!(it.stage, Stage::Going | Stage::Gone));
        let Some(id) = copy.map(|it| it.id()) else { return };
        self.taken_back = None;
        drop(Resends::change(&self.key, &id, cx, |copy| copy.stage = Stage::Gone));
    }

    /// Another part of the app has changed the copy, or a late answer did.
    pub(super) fn copy_changed(&mut self, cx: &mut Context<Self>) {
        let is_unclear = Resends::of(&self.key, cx).is_some_and(|it| it.stage == Stage::Unclear);
        if is_unclear && self.is_live() {
            self.open(cx);
        }
        self.forget_change(cx);
        self.redraw(cx);
    }

    /// Hermes has forgotten a message, which can be the one that it was asked to forget long ago.
    pub(super) fn was_forgotten(&mut self, row: i64, cx: &mut Context<Self>) {
        let copy = Resends::of(&self.key, cx).cloned();
        if let Some(copy) = copy.filter(|it| it.clone().forgotten(row)) {
            self.looking = None;
            drop(Resends::change(&self.key, &copy.id(), cx, |copy| _ = copy.forgotten(row)));
        }
    }

    /// Opens the edit again that the user had finished, if Hermes still has the old message.
    pub(super) fn restore_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.answer_box.is_open() {
            // The box is for something else now, and has the edit again after that.
            return;
        }
        let Some(copy) = Resends::of(&self.key, cx).filter(|it| it.is_edited) else { return };
        let (id, words) = (copy.id(), copy.parts().1);
        if copy.stage != Stage::Old {
            // Hermes has forgotten the old message after all, so there is nothing to change any more.
            let is_gone = |it: &mut Editing| {
                it.row() == Some(copy.row) && matches!(copy.stage, Stage::Missing { .. } | Stage::Gone)
            };
            let Some(Editing { draft, attachments, kept, quote, .. }) = self.editing.take_if(is_gone) else {
                return;
            };
            (self.attachments, self.kept, self.quote) = (attachments, kept, quote);
            let text = self.composer.read(cx).value();
            let new = if text.trim() == words { String::new() } else { text.to_string() };
            let both = [new, draft.to_string()].join("\n\n");
            return self.set_draft(both.trim().to_owned().into(), window, cx);
        }
        if self.editing.is_none() && self.is_ready() && self.taken_back.as_ref() != Some(&id) {
            self.take_back(window, cx);
        }
    }

    /// Puts the message back to where the user writes.
    fn take_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(copy) = Resends::of(&self.key, cx).cloned() else { return };
        self.taken_back = Some(copy.id());
        cx.spawn_in(window, async move |this, cx| {
            let (mut files, mut problem) = (Vec::new(), None);
            for file in &copy.files {
                let (reading, name) = (store::resend_file(file.file.clone()), file.name.clone());
                let read = async { Attachment::new(name, reading.await?, None) };
                match read.await {
                    Ok(file) => files.push(file),
                    Err(_) => problem = Some(format!("{} is gone, so it has to be added again.", file.name)),
                }
            }
            this.update_in(cx, |this, window, cx| {
                let (kept, words) = copy.parts();
                if copy.stage == Stage::Old
                    && let Some(id) = copy.replaces()
                {
                    this.resume_edit(id, (kept, words), &copy, window, cx);
                    this.queue_error =
                        copy.why.clone().map(|why| format!("The change isn't saved. {why}").into());
                } else if copy.stage == Stage::Old {
                    let of = Target::Last { row: copy.row, last: None };
                    this.start_editing(of, kept, words, copy.quote(), window, cx);
                    this.attachments = files;
                } else {
                    this.draft_files().splice(0..0, files);
                    this.give_back(words, kept, copy.quote(), window, cx);
                }
                this.attach_error = problem.map(Into::into);
                // As long as Hermes can still forget the old message, the copy stays too.
                if copy.stage != Stage::Old || copy.is_over(this.model.revision) {
                    Resends::end(&this.key, &copy.id(), cx);
                }
                cx.emit(ChatEvent::Changed);
                this.redraw(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Sends a message once more that may not have arrived. Hermes takes it only once.
    pub(super) fn send_copy(&mut self, cx: &mut Context<Self>) {
        let copy = Resends::of(&self.key, cx).filter(|it| it.is_whole && it.mark().is_some());
        let (Some(copy), Some(gateway)) = (copy.cloned(), self.gateway.clone()) else { return };
        let (chat, id) = (self.key.clone(), copy.id());
        if let Some(why) = commands::why_no_message(&copy.parts().1) {
            drop(Resends::change(&chat, &id, cx, |copy| copy.why = Some(why.into())));
            return self.redraw(cx);
        }
        drop(Resends::change(&chat, &id, cx, |copy| (copy.stage, copy.why) = (Stage::Going, None)));
        cx.emit(ChatEvent::Sent);
        self.show_sending(&id, copy.shown(), copy.quote(), cx);
        let subscription = self.subscription.clone();
        cx.spawn(async move |this, cx| {
            let result = deliver(&gateway, &chat, &id, cx).await;
            drop(subscription);
            this.update(cx, |this, cx| this.delivered(&id, result, cx)).ok();
        })
        .detach();
    }

    /// Says that a message wasn't sent, or that nobody knows whether it arrived.
    pub(super) fn unsent(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let copy = &Resends::of(&self.key, cx)?.clone();
        let (is_settled, is_gone) = match copy.stage {
            Stage::Missing { is_settled } => (is_settled, false),
            Stage::Gone => (true, true),
            // The words of a change are nowhere else meanwhile.
            Stage::Unclear | Stage::Going if copy.replaces().is_some() && !self.is_changing_queued() => {
                (false, false)
            }
            _ => return None,
        };
        let title = match is_settled {
            true => "This message wasn't sent",
            false => "This message may not have arrived",
        };
        let about = match is_settled {
            _ if is_gone => {
                "It can't go to this chat any more. If you dismiss this, your words go back to the box below."
            }
            true => "Hermes doesn't have it any more. If you dismiss this, it goes back to the box below.",
            false => {
                "To try again can't send it twice. You can dismiss this once it is sure that it didn't arrive, \
                 which takes about a minute."
            }
        };
        let change = copy.waiting.is_some() && !is_gone;
        let change = change.then(|| self.unsent_change(copy, cx));
        let (title, about, own) = match change {
            Some((title, about, button)) => (title, about, Some(button)),
            None => (title, about, None),
        };
        let is_taken = self.taken_back.as_ref() == Some(&copy.id()) || copy.stage == Stage::Going;
        let again = (copy.is_whole && !is_gone).then(|| {
            let again = own.unwrap_or_else(|| {
                let again = card_button("send-again", "Try again");
                again.on_click(cx.listener(|this, _, _, cx| this.send_copy(cx)))
            });
            again.primary().disabled(!self.is_ready() || is_taken)
        });
        let dismiss = card_button("take-back", "Dismiss")
            .outline()
            .disabled(!is_settled || is_taken || self.editing.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.take_back(window, cx)));
        let (kept, words) = copy.parts();
        let names = kept.iter().map(|it| refs::name(&it.path)).chain(copy.files.iter().map(|it| &*it.name));
        let names = names.collect::<Vec<_>>().join(", ");
        let copy_words = is_gone.then(|| {
            let text = words.clone();
            card_button("copy-unsent", "Copy")
                .primary()
                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        });
        let buttons = copy_words.into_iter().chain(again).chain([dismiss]).collect();
        let id = SharedString::from(format!("unsent-{}", copy.id()));
        let card = UnsentCard { id, title, why: copy.why.clone(), about, files: names, text: words, buttons };
        Some(card.draw(theme, window, cx))
    }

    /// Whether the last message goes out as the user changed it, and neither the disk nor Hermes has that yet.
    pub fn is_sending_edit(&self, cx: &gpui::App) -> bool {
        let is_edited = matches!(&self.editing, Some(Editing { of: Target::Last { .. }, .. }));
        let is_copied = Resends::of(&self.key, cx).is_some_and(|it| it.stage == Stage::Going);
        self.is_preparing && is_edited && !is_copied
    }

    fn start_rewriting(&mut self, cx: &mut Context<Self>) {
        self.is_preparing = true;
        self.rewrite_error = None;
        self.redraw(cx);
    }
}

const NOT_AGAIN: &str = "Nothing was sent again.";

/// Reads the last message of the user, and makes sure that it is the right one.
async fn read_stored(gateway: &Gateway, params: Value, expected: &Expected) -> Result<Stored> {
    let mut params = newest_page(params);
    let mut rows = Vec::new();
    let (row, text) = loop {
        let page = read_page(gateway, params.clone()).await?;
        rows.splice(0..0, page.rows);
        if let Some(found) = transcript::last_question(&rows) {
            break found;
        }
        // Hermes may have done a lot since.
        let Some(cursor) = page.older else { bail!("Hermes doesn't have it any more.") };
        params["cursor"] = cursor.into();
    };
    let start = rows.iter().position(|it| it["row_id"] == row).unwrap_or(0);
    if rows.get(start).is_some_and(transcript::has_news) {
        bail!("Hermes got it together with other news, which would be lost.");
    }
    let (files, words) = refs::split_kept(&text);
    let quote = rows.get(start).and_then(transcript::quote);
    let stored = Stored { row, files, words, quote, rows: rows.split_off(start) };
    if !expected.fits(&stored) {
        bail!("Something else was written in the chat meanwhile.");
    }
    Ok(stored)
}

/// Makes Hermes forget the last message. What comes in its place is on the disk before, with its files, and
/// Hermes has those too, so that nothing can stop it from going out afterwards.
async fn rewind(
    this: &WeakEntity<ChatView>,
    gateway: &Gateway,
    session: &Session,
    expected: &Expected,
    edited: Option<Edited>,
    cx: &mut AsyncApp,
) -> Rewound {
    let is_edited = edited.is_some();
    let mut ready: Option<Ready> = None;
    let mut last = None;
    for _ in 0..3 {
        // Hermes only changes the chat if nothing has happened there since, so this comes before the rows are
        // read. All that could be lost is among them then.
        let known = this.read_with(cx, |this, _| {
            (
                this.params(json!({})),
                this.model.revision,
                this.model.generation,
                this.key.clone(),
                this.title.clone(),
            )
        });
        let Ok((params, revision, generation, chat, title)) = known else {
            return Rewound::Refused(
                anyhow!("The chat was closed."),
                ready.filter(|_| is_edited).map(Box::new),
            );
        };
        let draft = |stored: Option<&Stored>| {
            let row = stored.map(|it| it.row).or(expected.row())?;
            let parts = edited.clone().or_else(|| stored.map(Stored::as_it_was))?;
            Some(Ready::new((chat.clone(), title.clone()), row, is_edited, &params, parts))
        };
        let refused = |error, ready: Option<Ready>| {
            let ready = ready.or_else(|| draft(None)).filter(|_| is_edited);
            Rewound::Refused(error, ready.map(Box::new))
        };
        let stored = match read_stored(gateway, params.clone(), expected).await {
            Ok(stored) => stored,
            Err(error) => return refused(error, ready),
        };
        // Before Hermes forgets anything, since it would run this instead of keeping it.
        let words = edited.as_ref().map_or(&stored.words, |it| &it.words);
        if let Some(why) = commands::why_no_message(words) {
            return refused(anyhow!(why), ready);
        }
        let newest = transcript::last_row(&stored.rows);
        if last.replace(newest).is_some_and(|last| last != newest) {
            return refused(anyhow!("Something else was written in the chat meanwhile."), ready);
        }
        let mut next = match ready.take() {
            Some(ready) => ready,
            None => {
                let Some(mut new) = draft(Some(&stored)) else { continue };
                if let Err(error) = new.upload(gateway, session, cx).await {
                    return refused(error, None);
                }
                new
            }
        };
        next.copy.revision = revision;
        let (copy, bytes) = (next.copy.clone(), next.bytes());
        let earlier = cx.update(|cx| Resends::of(&chat, cx).cloned());
        if let Err(error) = cx.update(|cx| Resends::start(copy, bytes, cx)).await {
            cx.update(|cx| Resends::take_back(&chat, &next.copy.id(), earlier, cx));
            return refused(error, Some(next));
        }
        let mut change = params.clone();
        change["request_id"] = uuid::Uuid::new_v4().to_string().into();
        change["expected_revision"] = revision.into();
        change["expected_generation"] = generation.into();
        change["operation"] = "rewind".into();
        change["payload"] = json!({"target_message_id": stored.row});
        match mutate(gateway, change).await {
            Ok(Ok(answer)) => {
                this.update(cx, |this, _| this.model.fence(&answer)).ok();
                return Rewound::Forgotten(Box::new(next));
            }
            Ok(Err(fences)) => {
                this.update(cx, |this, _| this.model.fence(&fences)).ok();
                ready = Some(next);
            }
            Err(error) if is_refused(&error) => return refused(error, Some(next)),
            Err(_) => return Rewound::Unclear,
        }
    }
    let ready = ready.filter(|_| is_edited).map(Box::new);
    Rewound::Refused(anyhow!("The chat changes all the time."), ready)
}

/// Sends a message that Hermes has made place for. If there is no answer, the copy stays until the rows of the
/// chat say what became of it.
async fn deliver(
    gateway: &Arc<Gateway>,
    chat: &ChatKey,
    id: &SubmissionId,
    cx: &mut AsyncApp,
) -> Result<Value> {
    let mut message = Value::Null;
    let mut was_sent = false;
    // A changed message is new to the history, and one that is only sent again isn't.
    let mut typed = None;
    let saving = cx.update(|cx| {
        Resends::change(chat, id, cx, |copy| {
            was_sent = copy.sent_at.replace(now()).is_some();
            copy.stage = Stage::Going;
            message = copy.message.clone();
            typed = copy.is_edited.then(|| copy.parts().1);
        })
    });
    let result = match saving.await {
        Ok(()) => reply::submit(gateway, "prompt.submit", message).await,
        // After a start, the app wouldn't know that it went out.
        Err(error) => Err(error.context(Refusal {
            code: 0,
            message: "It can't be saved on this computer.".into(),
            data: Value::Null,
        })),
    };
    cx.update(|cx| match &result {
        Ok(_) => {
            Resends::end(chat, id, cx);
            if let Some(typed) = &typed {
                History::add(gateway, (chat.machine.clone(), chat.profile.clone()), typed, cx);
            }
        }
        Err(error) => drop(Resends::change(chat, id, cx, |copy| {
            // An earlier try may have arrived, whatever is said about this one.
            if is_refused(error) && !was_sent {
                copy.sent_at = None;
            }
            copy.why = Some(copy.why_refused(error).into());
            if !gateway.has_replies() {
                // Without it, the next try works.
                copy.drop_quote();
            }
            copy.stage = Stage::Unclear;
        })),
    });
    result
}

impl Expected {
    fn row(&self) -> Option<i64> {
        match self {
            Self::Row { row, .. } => Some(*row),
            Self::Words(_) | Self::Failed { .. } => None,
        }
    }
}

impl Stored {
    fn as_it_was(&self) -> Edited {
        let (words, kept) = (self.words.clone(), self.files.clone());
        Edited { words, kept, attachments: Vec::new(), quote: self.quote.clone() }
    }
}

impl Ready {
    fn new(
        (chat, title): (ChatKey, SharedString),
        row: i64,
        is_edited: bool,
        params: &Value,
        Edited { words, kept, attachments, quote }: Edited,
    ) -> Self {
        let references = kept.iter().map(Kept::shown).collect::<Vec<_>>();
        let mut message = params.clone();
        message["submission_id"] = uuid::Uuid::new_v4().to_string().into();
        message["text"] = with_references(&references, &words).into();
        if let Some(quote) = quote {
            message["reply_to"] = quote.wire();
        }
        let mut ready = Self {
            copy: Resend {
                chat,
                title,
                row,
                waiting: None,
                revision: None,
                message,
                files: Vec::new(),
                is_whole: false,
                is_edited,
                sent_at: None,
                stage: Stage::Unclear,
                why: None,
            },
            attachments,
            shown: String::new(),
        };
        ready.name_files();
        ready
    }

    /// The files that have to be on the disk. Hermes keeps those that it has, except for pictures.
    fn own_files(&self) -> impl Iterator<Item = &Attachment> {
        self.attachments.iter().filter(|it| !self.copy.is_whole || it.image_type.is_some())
    }

    fn name_files(&mut self) {
        let file = |it: &Attachment| File { name: it.name.clone(), file: uuid::Uuid::new_v4().to_string() };
        self.copy.files = self.own_files().map(file).collect();
    }

    fn bytes(&self) -> Bytes {
        let files = self.copy.files.iter().map(|it| it.file.clone());
        files.zip(self.own_files().map(|it| it.bytes.clone())).collect()
    }

    /// Hands all files to Hermes. It takes a picture only right after it was uploaded, and keeps the one of an
    /// earlier message for a day, so that one is read first and uploaded again.
    async fn upload(&mut self, gateway: &Gateway, session: &Session, cx: &AsyncApp) -> Result<()> {
        let (kept, words) = self.copy.parts();
        let (pictures, kept): (Vec<_>, Vec<_>) = kept.into_iter().partition(|it| it.is_seen);
        let mut attachments = Vec::new();
        for picture in pictures {
            let name = refs::name(&picture.path).to_owned();
            let (session, message) = (session.clone(), self.copy.message.clone());
            let read = cx.background_spawn(async move {
                let string = |key: &str| message[key].as_str().unwrap_or_default();
                let bytes = session.run_on_file(|client| {
                    let mut bytes = Vec::new();
                    let (profile, chat) =
                        (ProfileId::new(string("profile")), ChatId::new(string("session_id")));
                    client.download(&profile, &chat, &picture.path, MAX_PICTURE, &mut bytes)?;
                    Ok(bytes)
                })?;
                Attachment::new(refs::name(&picture.path).to_owned(), bytes, None)
            });
            match read.await {
                Ok(file) => attachments.push(file),
                Err(error) => bail!("{error} You can edit your message and take {name} out of it."),
            }
        }
        attachments.append(&mut self.attachments);
        self.attachments = attachments;
        Upload { gateway, session, message: &mut self.copy.message, is_command: false }
            .run(&kept, &self.attachments, &words, cx)
            .await?;
        let own = self.attachments.iter().map(Attachment::reference);
        let references = kept.iter().map(Kept::shown).chain(own).collect::<Vec<_>>();
        self.shown = with_references(&references, &words);
        (self.copy.is_whole, self.copy.stage) = (true, Stage::Going);
        self.name_files();
        Ok(())
    }
}

impl Resend {
    /// How the chat shows it, if the app started since.
    pub(super) fn shown(&self) -> String {
        let (kept, words) = self.parts();
        let images = self.message["attachments"].as_array().into_iter().flatten();
        let images = images.filter_map(|it| Some(refs::image_reference(it["path"].as_str()?)));
        with_references(&kept.iter().map(Kept::shown).chain(images).collect::<Vec<_>>(), &words)
    }

    fn why_refused(&self, error: &anyhow::Error) -> String {
        let has_images = self.message["attachments"].is_array();
        match error.downcast_ref::<Refusal>() {
            Some(refusal) if refusal.message == "invalid_params" && has_images => {
                "Hermes doesn't have its pictures any more. If you dismiss this, you can send them again."
                    .into()
            }
            _ => reason(error),
        }
    }
}

fn reason(error: &anyhow::Error) -> String {
    let refusal = error.downcast_ref::<Refusal>();
    let detail = refusal.and_then(|it| it.data["detail"].as_str()).unwrap_or_default();
    match error.to_string().as_str() {
        _ if detail.starts_with("compacted:") => "Hermes has summarized it already.".into(),
        "session_busy" => "Hermes works in this chat.".into(),
        other => other.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(row: i64, words: &str, more: &[Value]) -> Stored {
        let mut rows = vec![json!({"role": "user", "row_id": row, "text": words})];
        rows.extend_from_slice(more);
        Stored { row, files: Vec::new(), words: words.into(), quote: None, rows }
    }

    #[test]
    fn only_rewrites_the_expected_message() {
        let words = |text: &str| Expected::Words(text.into());
        assert!(words("Hi").fits(&stored(4, "Hi", &[])) && !words("Hi").fits(&stored(4, "Hi there", &[])));
        assert!(words("").fits(&stored(4, IMAGE_QUESTION, &[])) && !words("").fits(&stored(4, "Hi", &[])));
        let reply = json!({"role": "assistant", "row_id": 6, "text": "Hello."});
        let row = |last| Expected::Row { row: 4, last };
        assert!(row(Some(4)).fits(&stored(4, "Hi", &[])) && !row(None).fits(&stored(5, "Hi", &[])));
        let more = stored(4, "Hi", &[reply]);
        assert!(!row(Some(4)).fits(&more), "the user hasn't seen the reply");
        assert!(row(Some(6)).fits(&more) && row(None).fits(&more));
    }

    #[test]
    fn a_retry_never_takes_an_answer_away() {
        let failed = json!({"role": "assistant", "row_id": 5, "text": "", "display_kind": "failed_turn"});
        let reply = json!({"role": "assistant", "row_id": 8, "text": "The build is done."});
        let expected = |row| Expected::Failed { row, rows: vec![4, 5], words: "Hi".into() };
        for expected in [expected(Some(4)), expected(None)] {
            assert!(expected.fits(&stored(4, "Hi", std::slice::from_ref(&failed))));
            assert!(!expected.fits(&stored(4, "Hi", &[failed.clone(), reply.clone()])));
            assert!(!expected.fits(&stored(4, "Hi", std::slice::from_ref(&reply))));
        }
        assert!(!expected(Some(4)).fits(&stored(9, "Hi", &[])));
        assert!(!expected(None).fits(&stored(4, "Something else", &[])));
    }

    #[test]
    fn a_copy_has_all_that_the_user_sends() {
        let chat = ChatKey { machine: "m".into(), profile: "p".into(), id: "c".into() };
        let kept = vec![
            Kept { path: "/a.txt".into(), is_seen: false },
            Kept { path: "/b.png".into(), is_seen: true },
        ];
        let file = Attachment::new("c.txt".into(), b"hi".to_vec(), None).unwrap();
        let params = json!({"session_id": "c", "profile": "p"});
        let quote = Quote::parse(&json!({"author": "assistant", "excerpt": "Here", "row_id": 2}));
        let edited = Edited {
            words: "Read it".into(),
            kept: kept.clone(),
            attachments: vec![file],
            quote: quote.clone(),
        };
        let ready = Ready::new((chat, "Roof".into()), 4, true, &params, edited);
        assert!(quote.is_some() && ready.copy.quote() == quote);
        assert_eq!(ready.copy.parts(), (kept, "Read it".into()));
        assert!(!ready.copy.id().is_empty() && !ready.copy.is_whole);
        let bytes = ready.bytes();
        assert_eq!((bytes.len(), &bytes[0].0, &**bytes[0].1), (1, &ready.copy.files[0].file, &b"hi"[..]));
    }

    #[test]
    fn says_why_it_does_not_work() {
        let refusal = |message: &str, detail: &str| {
            reason(&Refusal { code: 4001, message: message.into(), data: json!({"detail": detail}) }.into())
        };
        assert_eq!(refusal("invalid_params", "compacted: gone"), "Hermes has summarized it already.");
        assert_eq!(refusal("session_busy", ""), "Hermes works in this chat.");
        assert_eq!(refusal("Nope", ""), "Nope");
    }
}
