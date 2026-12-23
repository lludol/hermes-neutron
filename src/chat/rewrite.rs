//! Changes the last message of the user, or sends it again. Hermes first forgets it, with all that came
//! after it, and then gets the message like any other.

use super::{ChatView, IMAGE_QUESTION, newest_page, read_page, try_mutate};
use crate::{
    attachment::Attachment,
    gateway::{Gateway, Refusal},
    refs::{self, Kept},
    theme::{Theme, pencil_icon, retry_icon},
    transcript::{self, Phase},
};
use anyhow::{Result, bail};
use gpui::{AsyncApp, Context, Div, SharedString, WeakEntity, Window, div, prelude::*};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::MoveToEnd,
};
use serde_json::{Value, json};

/// The message that the user changes now.
pub(super) struct Editing {
    row: i64,
    /// What was in the composer before, which comes back after this.
    draft: SharedString,
    attachments: Vec<Attachment>,
}

impl Editing {
    pub(super) fn into_draft(self) -> SharedString {
        self.draft
    }
}

/// The last message of the user, as Hermes has it.
struct Stored {
    row: i64,
    files: Vec<Kept>,
    words: String,
}

/// What the message has to be. Another app may have written in the chat meanwhile.
enum Expected {
    Row(i64),
    Words(String),
}

impl Expected {
    fn fits(&self, stored: &Stored) -> bool {
        // Hermes stores a question for images that came without words.
        let words = |text: &str| if text == IMAGE_QUESTION { String::new() } else { text.to_owned() };
        match self {
            Self::Row(row) => *row == stored.row,
            Self::Words(text) => words(text) == words(&stored.words),
        }
    }
}

impl ChatView {
    /// Whether Hermes can forget the last message now.
    fn can_rewrite(&self) -> bool {
        let chat = &self.transcript;
        let is_free = chat.phase == Phase::Idle && chat.queued.is_empty() && chat.lost.is_none();
        is_free && self.is_ready() && self.editing.is_none() && !self.key.is_new()
    }

    /// The buttons next to the last message, which show up when the pointer is there.
    pub(super) fn rewrite_buttons(&self, index: usize, cx: &mut Context<Self>) -> Option<Div> {
        if self.transcript.last_question().is_none_or(|(last, _)| last != index) || !self.can_rewrite() {
            return None;
        }
        let edit = Button::new("edit").icon(pencil_icon()).tooltip("Edit");
        let retry = Button::new("again").icon(retry_icon()).tooltip("Send again");
        let edit = edit.on_click(cx.listener(|this, _, window, cx| this.edit_last(window, cx)));
        let retry = retry.on_click(cx.listener(|this, _, window, cx| {
            if let Some(expected) = this.expected() {
                this.replace_last(expected, None, window, cx);
            }
        }));
        let buttons = [edit, retry].map(|button| button.ghost().xsmall());
        Some(div().flex().flex_none().children(buttons))
    }

    /// The line above the composer that says what the text there is for.
    pub(super) fn editing_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        self.editing.as_ref()?;
        let cancel = Button::new("cancel-edit").ghost().xsmall().label("Cancel").disabled(self.is_preparing);
        let cancel = cancel.on_click(cx.listener(|this, _, window, cx| this.cancel_edit(window, cx)));
        let line = div().flex().items_center().justify_between().gap_2().px_2().text_xs();
        Some(line.text_color(theme.muted).child("Editing your last message").child(cancel))
    }

    fn expected(&self) -> Option<Expected> {
        let (_, text) = self.transcript.last_question().filter(|_| self.can_rewrite())?;
        Some(Expected::Words(refs::split_message(text).1))
    }

    /// Puts the last message into the composer.
    fn edit_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(expected), Some(gateway)) = (self.expected(), self.gateway.clone()) else { return };
        self.start_rewriting(cx);
        let params = self.params(json!({}));
        cx.spawn_in(window, async move |this, cx| {
            let stored = read_stored(&gateway, params, &expected).await;
            this.update_in(cx, |this, window, cx| {
                this.is_preparing = false;
                match stored {
                    Ok(stored) => {
                        let draft = this.composer.read(cx).value();
                        let attachments = std::mem::take(&mut this.attachments);
                        this.editing = Some(Editing { row: stored.row, draft, attachments });
                        this.kept = stored.files;
                        this.set_draft(stored.words.into(), window, cx);
                        this.focus(window, cx);
                        window.dispatch_action(Box::new(MoveToEnd), cx);
                    }
                    Err(error) => this.rewrite_error = Some(reason(&error).into()),
                }
                this.redraw(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_preparing {
            return;
        }
        let Some(Editing { draft, attachments, .. }) = self.editing.take() else { return };
        self.kept.clear();
        self.attachments = attachments;
        self.rewrite_error = None;
        self.set_draft(draft, window, cx);
        self.focus(window, cx);
        self.redraw(cx);
    }

    /// Sends the changed message instead of the old one.
    pub(super) fn finish_edit(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editing) = &self.editing {
            self.replace_last(Expected::Row(editing.row), Some(text), window, cx);
        }
    }

    /// Makes Hermes forget the last message, and then sends `text`, or the same message again.
    fn replace_last(
        &mut self,
        expected: Expected,
        text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.start_rewriting(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = rewind(&this, &gateway, &expected, cx).await;
            this.update_in(cx, |this, window, cx| {
                this.is_preparing = false;
                let stored = match result {
                    Ok(stored) => stored,
                    Err(error) => {
                        this.rewrite_error =
                            Some(format!("The message is still the old one. {}", reason(&error)).into());
                        return this.redraw(cx);
                    }
                };
                this.transcript.rewind();
                this.shown = None;
                let count = this.transcript.entries().len();
                this.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
                // What the user was writing before isn't a part of this message.
                match (text, this.editing.take()) {
                    (Some(text), Some(Editing { draft, attachments, .. })) => {
                        this.send(text, window, cx);
                        this.attachments = attachments;
                        this.set_draft(draft, window, cx);
                    }
                    _ => {
                        let attachments = std::mem::take(&mut this.attachments);
                        this.kept = stored.files;
                        this.send(stored.words, window, cx);
                        this.attachments = attachments;
                    }
                }
                this.redraw(cx);
            })
            .ok();
        })
        .detach();
    }

    fn start_rewriting(&mut self, cx: &mut Context<Self>) {
        self.is_preparing = true;
        self.rewrite_error = None;
        self.redraw(cx);
    }
}

/// Reads the last message of the user, and makes sure that it is the right one.
async fn read_stored(gateway: &Gateway, params: Value, expected: &Expected) -> Result<Stored> {
    let mut params = newest_page(params);
    let (row, text) = loop {
        let page = read_page(gateway, params.clone()).await?;
        if let Some(found) = transcript::last_question(&page.rows) {
            break found;
        }
        // Hermes may have done a lot since.
        let Some(cursor) = page.older else { bail!("Hermes doesn't have it any more.") };
        params["cursor"] = cursor.into();
    };
    let (files, words) = refs::split_kept(&text);
    let stored = Stored { row, files, words };
    if !expected.fits(&stored) {
        bail!("Something else was written in the chat meanwhile.");
    }
    Ok(stored)
}

async fn rewind(
    this: &WeakEntity<ChatView>,
    gateway: &Gateway,
    expected: &Expected,
    cx: &mut AsyncApp,
) -> Result<Stored> {
    for _ in 0..3 {
        // If the chat has changed, the last message may be another one, so it is read again each time.
        let params = this.read_with(cx, |this, _| this.params(json!({})))?;
        let stored = read_stored(gateway, params, expected).await?;
        let target = json!({"target_message_id": stored.row});
        if let Some(answer) = try_mutate(this, gateway, "rewind", target, cx).await? {
            this.update(cx, |this, _| this.model.fence(&answer)).ok();
            return Ok(stored);
        }
    }
    bail!("The chat changes all the time.")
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

    #[test]
    fn only_rewrites_the_expected_message() {
        let stored = |row, words: &str| Stored { row, files: Vec::new(), words: words.into() };
        let words = |text: &str| Expected::Words(text.into());
        assert!(words("Hi").fits(&stored(4, "Hi")) && !words("Hi").fits(&stored(4, "Hi there")));
        assert!(words("").fits(&stored(4, IMAGE_QUESTION)) && !words("").fits(&stored(4, "Hi")));
        assert!(Expected::Row(4).fits(&stored(4, "Hi")) && !Expected::Row(4).fits(&stored(5, "Hi")));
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
