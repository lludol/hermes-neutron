//! What Hermes asks, with the answers, and the card of a turn that it lost. How the message box takes an answer is in
//! `answer`.

use super::{
    ChatView,
    answer::Receipt,
    cards::{Asking, card_button, card_buttons, card_id, card_parts, card_title},
    code,
    pieces::marked_code,
    visible,
};
use crate::{
    effect,
    gateway::Refusal,
    secret::{self, Fields, SecretEvent},
    theme::{Theme, selectable},
    transcript::{FileChange, Lost, Prompt, PromptKind, Secret},
};
use gpui::{
    AnyElement, App, Context, Div, Focusable, HighlightStyle, Hsla, SharedString, Window, div, prelude::*,
    rems,
};
use gpui_kit::component::{Disableable, button::ButtonVariants};
use serde_json::{Value, json};
use std::ops::Range;

impl ChatView {
    /// Tells Hermes that the user has seen the lost turn, so that it goes on with what waits.
    pub(super) fn dismiss_lost(&mut self, lost: &Lost, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.is_dismissing = true;
        if let Some(lost) = &mut self.transcript.lost {
            lost.error = None;
        }
        cx.notify();
        let id = lost.id.clone();
        let params = self.params(json!({"admission_id": id, "execution_generation": lost.generation}));
        cx.spawn(async move |this, cx| {
            let result = gateway.call("prompt.resolve_unknown", params).await;
            this.update(cx, |this, cx| {
                this.is_dismissing = false;
                match result {
                    Ok(_) => {
                        this.transcript.dismissed(&id);
                        this.changed(Vec::new(), cx);
                    }
                    Err(error) => {
                        // It may be dismissed elsewhere or held by now, so look at what is true. If the user
                        // still can dismiss it, the card says why it didn't work.
                        let error = format!("Can't dismiss this. Try again. {error}");
                        this.transcript.dismiss_failed(&id, error);
                        this.open(cx);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn question(&self) -> Option<&Prompt> {
        self.transcript.prompts.first().filter(|prompt| matches!(prompt.kind, PromptKind::Question { .. }))
    }

    /// Whether the user could read what Hermes asks, so that what was typed can be the answer.
    pub(super) fn has_read_question(&self, window: &Window, cx: &mut Context<Self>) -> bool {
        self.asked.as_ref().is_some_and(|look| look.update(cx, |look, _| look.is_read(window)))
    }

    /// The first prompt, if it asks for something secret.
    pub(super) fn secret(&self) -> Option<&Prompt> {
        self.transcript.prompts.first().filter(|prompt| matches!(prompt.kind, PromptKind::Secret(_)))
    }

    /// Has the right fields for the first prompt.
    pub(super) fn update_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.secret() else {
            self.fields = None;
            return;
        };
        let PromptKind::Secret(secret) = &prompt.kind else { return };
        if let Some(fields) = self.fields.clone().filter(|fields| fields.read(cx).id == prompt.id) {
            let is_live = self.is_live();
            return fields.update(cx, |fields, cx| fields.set_live(is_live, cx));
        }
        let (id, secret) = (prompt.id.clone(), secret.clone());
        let fields = cx.new(|cx| Fields::new(id, secret, window, cx));
        cx.subscribe_in(&fields, window, |this, fields, SecretEvent(value), window, cx| {
            // To skip it can't do any harm.
            if !this.is_live() || !value.is_empty() && !this.has_read_question(window, cx) {
                return;
            }
            let Some(gateway) = this.gateway.clone() else { return };
            let id = fields.read(cx).id.clone();
            // There is no reply. If the connection is lost right now, Hermes asks again.
            gateway.respond(&id, value);
            this.transcript.settle(&id);
            this.fields = None;
            this.changed(Vec::new(), cx);
            this.focus(window, cx);
        })
        .detach();
        // Somebody who writes a message goes on with it.
        let composer = self.composer.read(cx);
        if composer.focus_handle(cx).is_focused(window) && composer.value().is_empty() {
            fields.update(cx, |fields, cx| fields.focus(window, cx));
        }
        self.fields = Some(fields);
    }

    pub(super) fn answer_question(&mut self, prompt: &Prompt, typed: String, cx: &mut Context<Self>) {
        let answer = match &prompt.kind {
            PromptKind::Question { is_multiple: true, .. } => {
                let picked = self.picks.iter().filter_map(|index| prompt.choices.get(*index));
                let all: Vec<_> = picked.chain((!typed.is_empty()).then_some(&typed)).collect();
                json!(all).to_string()
            }
            _ => typed,
        };
        self.answer(prompt, "clarify.respond", json!({"answer": answer}), cx);
    }

    pub(super) fn answer(
        &mut self,
        prompt: &Prompt,
        method: &'static str,
        answer: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.answering = Some(prompt.id.clone());
        cx.notify();
        let mut params = self.params(answer);
        params["prompt_id"] = (*prompt.id).into();
        params["execution_generation"] = prompt.generation.into();
        let id = prompt.id.clone();
        cx.spawn(async move |this, cx| {
            let result = gateway.call(method, params).await;
            this.update(cx, |this, cx| match result {
                Ok(answer) => {
                    // It can be answered elsewhere already, or be over.
                    let is_over = answer["status"] == "already_resolved";
                    this.answer_box.settle(&id, if is_over { Receipt::Refused } else { Receipt::Taken });
                    this.transcript.settle(&id);
                    this.changed(Vec::new(), cx);
                }
                // It may be answered elsewhere or too late, so look at what is true now.
                Err(error) => {
                    let is_refused = error.downcast_ref::<Refusal>().is_some_and(Refusal::is_sure);
                    this.answer_box.settle(&id, if is_refused { Receipt::Refused } else { Receipt::Lost });
                    this.open(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn prompt(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.transcript.prompts.first()?;
        let is_busy = self.answering.is_some() || !self.is_at_rest();
        let mut buttons = card_buttons();
        let (title, content, answers) = match &prompt.kind {
            PromptKind::Secret(secret) => {
                let command = match secret {
                    Secret::Sudo { command } if !command.is_empty() => Some(command.clone()),
                    _ => None,
                };
                let fields = self.fields.clone()?;
                let command = command.map(|it| code("command", visible(&it), theme, cx));
                let text = secret::text(secret);
                let content =
                    (text.is_some() || command.is_some()).then(|| div().children(text).children(command));
                (card_title(secret::title(secret)), content, div().child(fields))
            }
            PromptKind::Command { .. } => return self.command_card(prompt, theme, window, cx),
            PromptKind::Approval { command, description, facts, change } => {
                // To refuse comes last, and not between two ways to agree.
                let mut choices = prompt.choices.iter().collect::<Vec<_>>();
                choices.sort_by_key(|choice| *choice == "deny");
                // The next prompt has other ids, so that it gets no click that was meant for this one.
                let id = |choice: &str| SharedString::from(format!("{choice}-{}", prompt.id));
                for choice in choices {
                    let label = match choice.as_str() {
                        "once" => "Allow once",
                        "session" => "Allow in this chat",
                        "always" => "Always allow",
                        "deny" => "Deny",
                        other => other,
                    };
                    let tooltip = match choice.as_str() {
                        "session" => Some("Allows this, and later ones like it in this chat without asking"),
                        "always" => Some("Allows this, and later ones like it in all chats without asking"),
                        _ => None,
                    };
                    let (prompt, choice) = (prompt.clone(), choice.clone());
                    let button = card_button(id(&choice), label.to_owned())
                        .when_some(tooltip, |button, tooltip| button.tooltip(tooltip))
                        .disabled(is_busy);
                    let button = if choice == "once" { button.primary() } else { button.outline() };
                    buttons = buttons.child(button.on_click(cx.listener(move |this, _, _, cx| {
                        this.answer(&prompt, "approval.respond", json!({"choice": choice}), cx);
                    })));
                }
                let command = match change {
                    Some(change) => Some(file_change(change, theme, cx)),
                    None => (!command.is_empty())
                        .then(|| div().child(code("command", visible(command), theme, cx))),
                };
                let content = div()
                    .when(!description.is_empty(), |content| content.child(visible(description)))
                    .children(effect::rows(facts, theme))
                    .children(command);
                (card_title("Hermes asks for permission"), Some(content), buttons)
            }
            PromptKind::Schedule { .. } => return self.schedule_card(prompt, theme, window, cx),
            PromptKind::Connection(it) => return self.connection_card(&prompt.id, it, theme, window, cx),
            PromptKind::Question { text, is_multiple } => {
                let is_multiple = *is_multiple;
                // The next question has other ids, so that it gets no click that was meant for this one.
                let id = |name: &str| SharedString::from(format!("{name}-{}", prompt.id));
                for (index, choice) in prompt.choices.iter().enumerate() {
                    let is_picked = self.picks.contains(&index);
                    let (prompt, answer) = (prompt.clone(), choice.clone());
                    let button =
                        card_button(id(&format!("choice-{index}")), choice.clone()).disabled(is_busy);
                    let button = if is_picked { button.primary() } else { button.outline() };
                    buttons = buttons.child(button.on_click(cx.listener(move |this, _, window, cx| {
                        if !is_multiple {
                            return this.answer_question(&prompt, answer.clone(), cx);
                        }
                        // The send button is for the answer from here on.
                        this.answer_instead(window, cx);
                        if !this.picks.remove(&index) {
                            this.picks.insert(index);
                        }
                        // More words can follow, and Enter sends it.
                        this.focus(window, cx);
                        cx.notify();
                    })));
                }
                let is_box_free = self.answer_box.is_open();
                let hint = match (is_multiple, prompt.choices.is_empty()) {
                    _ if self.is_changing_queued() => "What is in the box below changes a waiting message.",
                    _ if !is_box_free => "What is in the box below is a draft, and goes out as a message.",
                    (true, _) => "Pick one or more, or type your answer below, and then send.",
                    (false, false) => "Pick one, or type your answer below.",
                    (false, true) => "Type your answer below.",
                };
                let hint = div().max_w_full().text_xs().text_color(theme.muted).child(hint);
                let instead = (!is_box_free).then(|| {
                    card_button(id("answer-instead"), "Type your answer")
                        .outline()
                        .tooltip("What is in the box comes back once you have answered")
                        .disabled(is_busy)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_instead(window, cx)))
                });
                let hint = card_buttons().child(hint);
                let text = selectable(id("question"), text.clone());
                let answers = card_parts()
                    .when(!prompt.choices.is_empty(), |answers| answers.child(buttons))
                    .child(hint.children(instead));
                (card_title("Hermes has a question"), Some(div().child(text)), answers)
            }
        };
        let (color, answers) = (theme.highlight, Some(answers));
        let asking = Asking { id: card_id(prompt), color, title, content, most: rems(20.), answers };
        Some(asking.draw(window, cx))
    }

    /// Says that Hermes lost a turn, and why new messages wait.
    pub(super) fn lost_card(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let lost = self.transcript.lost.clone()?;
        if let Some(card) = self.unread_card(&lost, window, theme, cx) {
            return Some(card);
        }
        let id = SharedString::from(format!("lost-{}-{}", lost.id, lost.is_held));
        let (color, most) = (theme.highlight, rems(20.));
        if lost.is_held {
            // Hermes stops looking after a while, and doesn't say so.
            let title = card_title("Hermes may still work on the last answer");
            let text = "It can't tell yet. New messages wait until it can. If this stays, restart Hermes.";
            let content = Some(div().child(text));
            return Some(Asking { id, color, title, content, most, answers: None }.draw(window, cx));
        }
        // Hermes takes back what this turn asked.
        let is_asking = self.transcript.prompts.iter().any(|it| Some(it.generation) == lost.generation);
        let error = lost.error.clone();
        let button = card_button("dismiss-lost", "Dismiss")
            .primary()
            .disabled(self.is_dismissing || !self.is_at_rest())
            .on_click(cx.listener(move |this, _, _, cx| this.dismiss_lost(&lost, cx)));
        let title = card_title("Hermes may not have finished the last answer");
        let content = div()
            .child("It won't go on with it. New messages wait until you dismiss this.")
            .when(is_asking, |it| it.child("Answer the question first, or it is dismissed too."))
            .children(error.map(|error| div().text_xs().text_color(theme.error).child(error)));
        let (content, answers) = (Some(content), Some(card_buttons().child(button)));
        Some(Asking { id, color, title, content, most, answers }.draw(window, cx))
    }
}

/// The whole change of a file, so that nobody agrees to what they can't see.
fn file_change(change: &FileChange, theme: Theme, cx: &App) -> Div {
    let diff = visible(&change.diff);
    let marks =
        line_colors(&diff, theme).into_iter().map(|(line, color)| (line, HighlightStyle::color(color)));
    let marks = marks.collect();
    // A path on two lines would look like more than the path.
    let path = visible(&change.path).replace('\n', "\\u{a}");
    let partial = "This change is too long to show whole. Its middle is missing.";
    card_parts()
        .child(selectable("path", path))
        .when(change.is_partial, |it| it.child(div().text_color(theme.warning).child(partial)))
        .child(marked_code("command", diff, marks, theme, cx))
}

/// The lines of a change that have a color, by the sign they begin with. `diff` is the text as it is shown.
fn line_colors(diff: &str, theme: Theme) -> Vec<(Range<usize>, Hsla)> {
    let mut end = 0;
    let lines = diff.split_inclusive('\n').filter_map(|line| {
        let start = end;
        end += line.len();
        let color = match line {
            _ if line.starts_with("@@") => theme.muted,
            _ if line.starts_with('+') => theme.success,
            _ if line.starts_with('-') => theme.error,
            _ => return None,
        };
        Some((start..start + line.trim_end_matches('\n').len(), color))
    });
    lines.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{random, theme::Palette};
    use proptest::prelude::*;

    fn theme() -> Theme {
        Palette::ALL[0].theme(false)
    }

    /// Each line that has a color, with the color.
    fn colored(diff: &str) -> Vec<(&str, Hsla)> {
        line_colors(diff, theme()).into_iter().map(|(range, color)| (&diff[range], color)).collect()
    }

    #[test]
    fn lines_have_the_color_of_their_sign() {
        let Theme { success, error, muted, .. } = theme();
        let diff = "@@ -1,3 +1,3 @@\n é\n-té\n\n+tea é\n+\n *** Update File: a.md\n \u{22ef}\n+\u{22ef}é";
        let expected = [
            ("@@ -1,3 +1,3 @@", muted),
            ("-té", error),
            ("+tea é", success),
            ("+", success),
            ("+\u{22ef}é", success),
        ];
        assert_eq!(colored(diff), expected);
        assert_eq!(colored(&visible("-a\r\n\u{200b}+b\r+c")), [("-a\\u{d}", error)]);
        assert_eq!(colored(""), []);
    }

    proptest! {
        #[test]
        fn any_change_can_be_colored(text in random::text(&["\n+", "\n-", "\n@@", "\n ", "+é", "-", "\r", "\u{202e}"])) {
            let diff = visible(&text);
            let ranges = line_colors(&diff, theme());
            let mut end = 0;
            for (range, _) in &ranges {
                prop_assert!(end <= range.start && range.start < range.end);
                // It is a whole line, without its end.
                let line = diff.get(range.clone());
                prop_assert!(line.is_some_and(|line| line.starts_with(['+', '-', '@']) && !line.contains('\n')));
                prop_assert!(range.start == 0 || diff[..range.start].ends_with('\n'));
                prop_assert!(range.end == diff.len() || diff[range.end..].starts_with('\n'));
                end = range.end;
            }
            let signed = diff.split('\n').filter(|it| ["+", "-", "@@"].iter().any(|sign| it.starts_with(sign)));
            prop_assert_eq!(ranges.len(), signed.count());
        }
    }
}
