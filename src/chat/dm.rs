//! Messages between agents in a chat: a row that unfolds where this agent wrote to others, and what another one wrote to
//! it, at the left like an answer.

use super::{
    ChatView,
    entry::{step_row, text_column, texts_with_state},
    kanban::{below, box_below},
};
use crate::{
    agents::{AgentKey, Faces, color},
    dm::{Asked, Letter, State},
    ids::ProfileId,
    theme::{Theme, subagent_icon, title_tooltip},
};
use gpui::{
    AnyElement, Context, Div, FontWeight, HighlightStyle, Hsla, Rems, SharedString, StyledText, Window, div,
    prelude::*, rems,
};
use gpui_kit::{base::TextView, component::Sizable};

/// The photo in a line of text.
const SMALL: Rems = rems(1.);

/// How another agent looks here.
struct Other {
    name: SharedString,
    color: Hsla,
    /// It is missing for one that this machine doesn't have.
    key: Option<AgentKey>,
}

impl Other {
    fn photo(&self, theme: Theme, cx: &gpui::App) -> AnyElement {
        match &self.key {
            Some(key) => Faces::draw(key, &self.name, SMALL, theme, cx).into_any_element(),
            None => subagent_icon().xsmall().text_color(self.color).into_any_element(),
        }
    }

    fn label(&self) -> Div {
        let name = div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD);
        name.text_color(self.color).child(self.name.clone())
    }
}

/// What the row says at its end.
fn state_in_words(state: State) -> SharedString {
    match state {
        State::Waiting => "Waiting".into(),
        State::Answered(0, _) => "No answer".into(),
        State::Answered(count, all) if count >= all => "Answered".into(),
        State::Answered(count, all) => format!("{count} of {all} answered").into(),
    }
}

impl ChatView {
    /// The agent of this machine with this handle, or only its handle. `name` is how it calls itself.
    fn other(&self, handle: &str, name: Option<&str>, theme: Theme, cx: &gpui::App) -> Other {
        // Behind another `@` is the machine of one that isn't here.
        let key = Faces::find(&self.key.machine, handle, cx);
        let known = key.as_ref().and_then(|key| Faces::name(key, cx));
        let named = name.map(|name| name.to_owned().into());
        let name = known.or(named).unwrap_or_else(|| handle.to_owned().into());
        let profile =
            key.as_ref().map_or_else(|| ProfileId::new(handle.to_owned()), |key| key.profile.clone());
        Other { name, color: color(&profile, theme), key }
    }

    /// Unfolds the row of a message to other agents, or closes it.
    fn toggle_asked(&mut self, key: u64, call: &str, cx: &mut Context<Self>) {
        if !self.open_asked.remove(call) {
            self.open_asked.insert(call.to_owned());
        }
        self.box_changed(key, cx);
    }

    /// The row of a message to other agents. `call` is the id of the call, which stays when the chat is read again.
    pub(super) fn asked(
        &self,
        key: u64,
        call: &str,
        asked: &Asked,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let others = asked.targets.iter().map(|handle| self.other(handle, None, theme, cx));
        let others: Vec<_> = others.collect();
        let mut text = if asked.wants_reply { "Asked " } else { "Told " }.to_owned();
        let mut marks = Vec::new();
        for (index, other) in others.iter().enumerate() {
            text.push_str(if index > 0 { ", " } else { "" });
            let start = text.len();
            text.push_str(&other.name);
            let style = HighlightStyle {
                color: Some(other.color),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..HighlightStyle::default()
            };
            marks.push((start..text.len(), style));
        }
        text.push_str(": ");
        text.push_str(asked.line());
        let text = SharedString::from(text);
        let line = div()
            .id("line")
            .flex_1()
            .min_w_0()
            .truncate()
            .child(StyledText::new(text.clone()).with_highlights(marks))
            .tooltip(title_tooltip(text));
        let state = asked.state().map(|state| {
            let color = match state {
                State::Waiting => theme.muted,
                State::Answered(count, all) if count >= all && count > 0 => theme.success,
                State::Answered(..) => theme.warning,
            };
            div().flex_none().text_xs().text_color(color).child(state_in_words(state))
        });
        let photo = others.first().map(|other| other.photo(theme, cx));
        let is_open = self.open_asked.contains(call);
        let call = call.to_owned();
        let row = step_row(
            ("asked", key),
            photo.unwrap_or_else(|| div().into_any_element()),
            [texts_with_state(line, None, state)],
            Some(is_open),
            theme,
        );
        let row =
            row.text_sm().on_click(cx.listener(move |this, _, _, cx| this.toggle_asked(key, &call, cx)));
        let details = is_open.then(|| self.asked_box(key, asked, theme, window, cx));
        div().child(row).children(details).into_any_element()
    }

    /// The whole message, and what came back.
    fn asked_box(
        &self,
        key: u64,
        asked: &Asked,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let style = theme.markdown(theme.text, window);
        let message = TextView::markdown(("asked-message", key), asked.message.clone()).style(style.clone());
        let answers = asked.answers().iter().enumerate().map(|(index, answer)| {
            // Hermes doesn't repeat who answered if there was only one.
            let to = if answer.to.is_empty() { asked.targets.first() } else { Some(&answer.to) };
            let other = to.map(|handle| self.other(handle, None, theme, cx));
            let nothing =
                (!answer.is_reply).then(|| div().flex_none().text_color(theme.warning).child("No answer"));
            let head = div().flex().items_center().gap_2().text_xs();
            let head = head
                .children(other.as_ref().map(|other| other.photo(theme, cx)))
                .children(other.as_ref().map(Other::label))
                .children(nothing);
            let id = SharedString::from(format!("asked-answer-{key}-{index}"));
            let text = TextView::markdown(id, answer.text.clone()).style(match answer.is_reply {
                true => style.clone(),
                false => theme.markdown(theme.muted, window),
            });
            below(theme).child(head).child(text)
        });
        let answers = answers.collect::<Vec<_>>();
        box_below(theme).child(message).children(answers)
    }

    /// What another agent wrote. It stands at the left, since the user didn't write it.
    pub(super) fn letter(&mut self, key: u64, letter: &Letter, theme: Theme, cx: &mut Context<Self>) -> Div {
        if !self.replies.contains_key(&key) {
            self.format(key, &letter.text, cx);
        }
        let other = self.other(&letter.handle, Some(&letter.name), theme, cx);
        let head = div().flex().items_center().gap_2().child(other.photo(theme, cx)).child(other.label());
        let line = div().absolute().left_0().top_0().h_full().w(gpui::px(2.)).bg(other.color.opacity(0.5));
        // The line ends the message, or it would run into the answer.
        let text = div().relative().ml(rems(0.4375)).pl(rems(1.0625)).child(line);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(head)
            .children(self.replies.get(&key).map(|reply| text.child(text_column(reply, theme))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_many_have_answered() {
        let words = |count, all| state_in_words(State::Answered(count, all)).to_string();
        assert_eq!([words(1, 1), words(0, 1), words(0, 3)], ["Answered", "No answer", "No answer"]);
        assert_eq!([words(2, 3), words(3, 3)], ["2 of 3 answered", "Answered"]);
        assert_eq!(state_in_words(State::Waiting), "Waiting");
    }
}
