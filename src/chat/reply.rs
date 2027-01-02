//! Replies to one message of the chat: the button at a message, with the one that copies it, the line above the message
//! box, and the line in the message that was sent. What Hermes gets is in `quote`. The quote is a part of what the user writes, so it goes where
//! the text and the files go: behind an answer or an edit, on the disk, and back if the message wasn't sent.

use super::{ChatView, remove};
use crate::{
    gateway::{Gateway, Refusal},
    quote::{Author, Quote},
    refs::{self, Part},
    theme::{Theme, icon_slot, reply_icon, title_tooltip},
    transcript::Item,
};
use anyhow::Result;
use gpui::{Context, Div, ListOffset, SharedString, Stateful, Task, Window, div, prelude::*, px, rems};
use gpui_kit::component::{
    Sizable,
    button::{Button, ButtonVariants},
    clipboard::Clipboard,
};
use serde_json::Value;
use std::time::Duration;

/// How long a message is marked after a click on what answers it.
const MARKED: Duration = Duration::from_millis(1600);

/// What the user hears from a Hermes before `reply_to`.
const TOO_OLD: &str = "This Hermes is too old for a reply to one message. Send it again as a normal message.";

/// The message that the user went to, by its entry's key, with what takes the mark away.
pub(super) type Marked = Option<(u64, Task<()>)>;

/// Hands a message to Hermes. One that is too old for a reply refuses all of it, and does nothing. It is never sent again
/// by itself, and no reply is offered any more until the next connection.
pub(super) async fn submit(gateway: &Gateway, method: &str, message: Value) -> Result<Value> {
    let has_quote = message["reply_to"].is_object();
    let has_images = message["attachments"].is_array();
    let result = gateway.call(method, message).await;
    match result {
        Err(error) if has_quote && is_too_old(&error, has_images) => {
            gateway.takes_no_replies();
            Err(Refusal { code: 0, message: TOO_OLD.into(), data: Value::Null }.into())
        }
        other => other,
    }
}

/// Whether a message didn't go out only because it was a reply.
pub(super) fn is_refused(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>().is_some_and(|it| it.message == TOO_OLD)
}

/// Whether Hermes doesn't know the field. It names the field, or only says that something is wrong with the message,
/// which can be its pictures too.
fn is_too_old(error: &anyhow::Error, has_images: bool) -> bool {
    let refusal = error.downcast_ref::<Refusal>().filter(|it| it.is_sure());
    refusal.is_some_and(|it| it.message.contains("reply_to") || it.message == "invalid_params" && !has_images)
}

impl ChatView {
    /// Whether Hermes can take a reply, as far as anybody knows.
    fn can_reply(&self) -> bool {
        let is_saving = self.editing.is_some() && self.is_preparing;
        !is_saving && !self.is_closed() && self.gateway.as_ref().is_none_or(|gateway| gateway.has_replies())
    }

    /// The button beside a message that shows up when the pointer is there.
    pub(super) fn reply_button(&self, index: usize, cx: &mut Context<Self>) -> Option<Button> {
        let entry = self.transcript.entries().get(index).filter(|_| self.can_reply())?;
        let key = entry.key;
        // What Hermes still writes can become something else, and a message can't answer itself.
        let is_open = self.open_reply == Some(key);
        let is_edited =
            self.is_changing_last() && self.transcript.last_question().is_some_and(|it| it.0 == index);
        if is_open || is_edited || self.transcript.is_of_command(entry) || Quote::of(entry).is_none() {
            return None;
        }
        let button = Button::new(("reply", key)).icon(reply_icon()).tooltip("Reply").ghost().xsmall();
        Some(button.on_click(cx.listener(move |this, _, window, cx| this.reply_to(key, window, cx))))
    }

    /// The button that copies a message, which shows up with the one for a reply.
    pub(super) fn copy_button(&self, index: usize) -> Option<Clipboard> {
        let entry = self.transcript.entries().get(index)?;
        let text = copy_text(&entry.item, self.open_reply == Some(entry.key))?;
        Some(Clipboard::new(("copy-message", entry.key)).tooltip("Copy").value(text))
    }

    /// The words of a message of the user, which the menu of its bubble copies.
    pub(super) fn menu_copy(&self, index: usize) -> Option<String> {
        copy_text(&self.transcript.entries().get(index)?.item, false)
    }

    fn reply_to(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self.transcript.entries().iter().find(|entry| entry.key == key);
        let Some(quote) = entry.and_then(Quote::of).filter(|_| self.can_reply()) else { return };
        // It is a message, and what was typed as an answer stays in the box, with a line that says so.
        self.leave_answer(window, cx);
        self.quote = Some(quote);
        self.focus(window, cx);
        cx.notify();
    }

    /// The user wants to write a normal message.
    pub(super) fn drop_quote(&mut self, cx: &mut Context<Self>) {
        if self.can_drop_quote() {
            self.quote = None;
            cx.notify();
        }
    }

    fn can_drop_quote(&self) -> bool {
        self.editing.is_none() || !self.is_preparing
    }

    /// Escape in the message box ends an edit, and only then takes the quote away.
    pub(super) fn step_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.editing {
            Some(_) => self.cancel_edit(window, cx),
            None => self.drop_quote(cx),
        }
    }

    /// The line above the message box that says what the text there answers.
    pub(super) fn reply_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let quote = self.quote.as_ref()?;
        let whom = match quote.author {
            Author::Hermes => "Replying to Hermes",
            Author::User => "Replying to yourself",
        };
        let text = SharedString::from(format!("{whom}: {}", quote.plain()));
        let row = div().flex().items_center().gap_2().px_2().text_xs().text_color(theme.muted);
        let line = div().id("replying").flex_1().min_w_0().truncate();
        let cancel = remove("drop-quote").on_click(cx.listener(|this, _, window, cx| {
            this.drop_quote(cx);
            this.focus(window, cx);
        }));
        let line = line.tooltip(title_tooltip(text.clone())).child(text);
        Some(row.child(icon_slot().child(reply_icon().xsmall())).child(line).child(cancel))
    }

    /// The line in a sent message that says what it answers. A click goes there, if that is loaded.
    pub(super) fn quoted_line(
        &self,
        index: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let entries = self.transcript.entries();
        let entry = entries.get(index)?;
        let quote = entry.quote.as_ref()?;
        let target = quote.find(&entries[..index]).map(|index| entries[index].key);
        let line = quote_line(("quote", entry.key), quote, theme).max_w(rems(20.));
        Some(line.when_some(target, |line, key| {
            line.cursor_pointer()
                .hover(|style| style.text_color(theme.text))
                .on_click(cx.listener(move |this, _, _, cx| this.go_to(key, cx)))
        }))
    }

    /// Scrolls to a message, and marks it for a moment.
    fn go_to(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(item_ix) = self.transcript.entries().iter().position(|entry| entry.key == key) else {
            return;
        };
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MARKED).await;
            this.update(cx, |this, cx| {
                this.marked = None;
                this.redraw(cx);
            })
            .ok();
        });
        self.marked = Some((key, timer));
        self.reveal(item_ix, cx);
        self.scroller.update(cx, |scroller, cx| {
            scroller.scroll_to_offset(ListOffset { item_ix, offset_in_item: px(0.) }, cx);
        });
        self.redraw(cx);
    }

    pub(super) fn is_marked(&self, key: u64) -> bool {
        self.marked.as_ref().is_some_and(|(marked, _)| *marked == key)
    }
}

/// What “Copy” puts into the clipboard: an answer as the Markdown that Hermes wrote, and a message of the user without
/// the lines that name its files. A message without words has nothing, and neither has an answer that is still written.
fn copy_text(item: &Item, is_open: bool) -> Option<String> {
    match item {
        Item::User(text) | Item::Said(text) => Some(refs::split_message(text).1).filter(|it| !it.is_empty()),
        Item::Letter(letter) => Some(letter.text.clone()).filter(|it| !it.is_empty()),
        Item::Assistant(text) if !is_open => {
            let is_words = |part: &Part| matches!(part, Part::Text(text) if !text.trim().is_empty());
            refs::split_reply(text, false).iter().any(is_words).then(|| text.clone())
        }
        _ => None,
    }
}

/// One line about what a message answers.
pub(super) fn quote_line(id: impl Into<gpui::ElementId>, quote: &Quote, theme: Theme) -> Stateful<Div> {
    let text = SharedString::from(quote.line());
    let line = div().id(id).flex().items_center().gap_1().min_w_0().text_xs().text_color(theme.muted);
    let line = line.tooltip(title_tooltip(text.clone())).child(icon_slot().child(reply_icon().xsmall()));
    line.child(div().min_w_0().truncate().child(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Transcript;
    use anyhow::anyhow;
    use serde_json::json;

    #[test]
    fn copies_the_whole_message() {
        let answer = "## Plan\n\n- **one**\n\n```sh\nls\n```\n\nMEDIA:/a/plan.pdf";
        assert_eq!(copy_text(&Item::Assistant(answer.into()), false).as_deref(), Some(answer));
        let files = "@file:/srv/a.txt\n@image:/srv/b.png\n\nRead **both**.\nThen say so.";
        for item in [Item::User(files.into()), Item::Said(files.into())] {
            assert_eq!(copy_text(&item, false).as_deref(), Some("Read **both**.\nThen say so."));
        }
    }

    #[test]
    fn copies_what_another_agent_wrote_without_its_name() {
        let letter = crate::dm::Letter::parse("Message from 🤖 Moss (@moss): Is it **dry**?").unwrap();
        assert_eq!(copy_text(&Item::Letter(letter.into()), false).as_deref(), Some("Is it **dry**?"));
    }

    #[test]
    fn copies_no_quote() {
        let mut chat = Transcript::default();
        let quote = json!({"author": "assistant", "excerpt": "Two fit.", "row_id": 1});
        chat.replace(&[
            json!({"role": "user", "text": "Which one?", "display_metadata": {"reply_to": quote}}),
        ]);
        let entry = &chat.entries()[0];
        assert!(entry.quote.is_some());
        assert_eq!(copy_text(&entry.item, false).as_deref(), Some("Which one?"));
    }

    #[test]
    fn some_entries_have_no_copy() {
        let none = |item, is_open| assert_eq!(copy_text(&item, is_open), None, "{item:?}");
        none(Item::Assistant("Half of it".into()), true);
        none(Item::Assistant(" \n".into()), false);
        none(Item::Assistant("MEDIA:/a/plan.pdf".into()), false);
        none(Item::User("@file:/srv/a.txt".into()), false);
        none(Item::Thinking("Hm".into()), false);
        none(Item::Notice("Stopped".into()), false);
        none(Item::Error("No".into()), false);
    }

    #[test]
    fn knows_an_old_hermes() {
        let refusal =
            |code, message: &str| Refusal { code, message: message.into(), data: Value::Null }.into();
        let unknown = "invalid params for prompt.submit: reply_to: Extra inputs are not permitted";
        assert!(
            is_too_old(&refusal(4000, unknown), true) && is_too_old(&refusal(4001, "invalid_params"), false)
        );
        // That can be the pictures.
        assert!(!is_too_old(&refusal(4001, "invalid_params"), true));
        for error in [refusal(4001, "queue_full"), refusal(5010, "storage_unavailable"), anyhow!("lost")] {
            assert!(!is_too_old(&error, false));
        }
    }
}
