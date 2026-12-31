//! Messages between agents in a chat: a row that unfolds where this agent wrote to others, and one line about what another
//! one wrote to it, or answered.

use super::{
    ChatView,
    boxed::Head,
    entry::{step_row, text_column, texts_with_state},
    kanban::{below, box_below},
};
use crate::{
    agents::{AgentKey, Faces, color},
    dm::{Answer, Asked, Letter, State, first_line},
    drawings,
    ids::ProfileId,
    theme::{Theme, beside_text, loader, subagent_icon, title_tooltip},
};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, HighlightStyle, Hsla, Rems, SharedString, StyledText, Window,
    div, prelude::*, rems,
};
use gpui_kit::{
    base::TextView,
    component::{
        Icon, IconName, Sizable,
        button::{Button, ButtonVariants},
    },
};
use std::ops::Range;

/// The most text of the tooltip of a line, in characters.
const MAX_TOOLTIP: usize = 2000;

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

/// A line with the names of agents in their colors.
struct Named {
    text: String,
    marks: Vec<(Range<usize>, HighlightStyle)>,
}

impl Named {
    fn new(before: &str, others: &[Other], after: &str) -> Self {
        let (mut text, mut marks) = (before.to_owned(), Vec::new());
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
        text.push_str(after);
        Self { text, marks }
    }

    /// The line, with `more` in its tooltip.
    fn draw(self, more: SharedString) -> gpui::Stateful<Div> {
        let text = StyledText::new(self.text).with_highlights(self.marks);
        div().id("line").flex_1().min_w_0().truncate().child(text).tooltip(title_tooltip(more))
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let others = asked.targets.iter().map(|handle| self.other(handle, None, theme, cx));
        let others: Vec<_> = others.collect();
        let verb = if asked.wants_reply { "Asked " } else { "Told " };
        let line = Named::new(verb, &others, &format!(": {}", asked.line()));
        let whole = line.text.clone().into();
        let line = line.draw(whole);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let style = theme.markdown(theme.text, window);
        let id = format!("asked-message-{key}").into();
        let message = drawings::markdown(id, &asked.message, window, cx).style(style);
        let answers = asked.answers().iter().enumerate().map(|(index, answer)| {
            let other = self.answering(asked, answer, theme, cx);
            let nothing =
                (!answer.is_reply).then(|| div().flex_none().text_color(theme.warning).child("No answer"));
            let head = div().flex().items_center().gap_2().text_xs();
            let head = head
                .children(other.as_ref().map(|other| other.photo(theme, cx)))
                .children(other.as_ref().map(Other::label))
                .children(nothing);
            below(theme).child(head).child(answer_text(key, index, answer, theme, window, cx))
        });
        let answers = answers.collect::<Vec<_>>();
        box_below(theme).child(message).children(answers)
    }

    /// Who gave this answer. Hermes doesn't repeat it if only one was asked.
    fn answering(&self, asked: &Asked, answer: &Answer, theme: Theme, cx: &gpui::App) -> Option<Other> {
        let to = if answer.to.is_empty() { asked.targets.first() } else { Some(&answer.to) };
        to.map(|handle| self.other(handle, None, theme, cx))
    }

    /// A small line in the middle that opens the box of an entry, with `more` in its tooltip. Without that, the box is open,
    /// and the line is its head, which closes it.
    fn talk_line(
        &self,
        key: u64,
        sign: AnyElement,
        line: Named,
        more: Option<&str>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_open = more.is_none();
        let more: String = more.unwrap_or(&line.text).chars().take(MAX_TOOLTIP).collect();
        let line = div().flex().min_w_0().when(is_open, |it| it.flex_1()).child(line.draw(more.into()));
        let row = step_row(("talk", key), sign, [line], Some(is_open), theme).min_w_0();
        let row = row.text_color(theme.muted).when(is_open, |it| it.flex_1());
        div().flex().justify_center().child(row.on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_box(key, cx);
        })))
    }

    /// What another agent wrote: one line about it, or all of it as the head of the box with the turn that it started.
    pub(super) fn letter(
        &mut self,
        key: u64,
        letter: &Letter,
        is_open: bool,
        head: Head,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let other = self.other(&letter.handle, Some(&letter.name), theme, cx);
        let sign = match head.is_working {
            true => loader(12., theme.accent).into_any_element(),
            false => other.photo(theme, cx),
        };
        if !is_open {
            let line = Named::new("", &[other], &format!(": {}", letter.line()));
            return self.talk_line(key, sign, line, Some(&letter.text), theme, cx).into_any_element();
        }
        if !self.replies.contains_key(&key) {
            self.format(key, &letter.text, cx);
        }
        let shows_text = !letter.is_from_routine || self.folds.shows_text(key);
        let row = if letter.is_from_routine {
            self.routine_line(key, sign, (&other, letter), head.is_open, theme, cx)
        } else {
            self.talk_line(key, sign, Named::new("", &[other], ""), None, theme, cx)
        };
        let text = self.replies.get(&key).filter(|_| shows_text).map(|reply| text_column(reply, theme));
        let text = text.map(|text| div().px(head.space).pt_2().pb_1().child(text));
        div().child(row.px(head.space - rems(0.5))).children(text).into_any_element()
    }

    /// The head of the open box of a message from a routine. It works like that of a notice about a task: a click folds the
    /// answer, and the button at the end shows all of the message, as the click does if there is no answer.
    fn routine_line(
        &self,
        key: u64,
        sign: AnyElement,
        (other, letter): (&Other, &Letter),
        is_open: Option<bool>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let after = if self.folds.shows_text(key) { "" } else { &format!(": {}", letter.line()) };
        let more: String = letter.text.chars().take(MAX_TOOLTIP).collect();
        let line = Named::new("", std::slice::from_ref(other), after).draw(more.into());
        let row =
            step_row(("talk", key), sign, [div().flex().flex_1().min_w_0().child(line)], is_open, theme);
        // Without an answer, it has no chevron, but still shows the message.
        let row = row.when(is_open.is_none(), |it| it.cursor_pointer().hover(|style| style.bg(theme.hover)));
        let row = row.flex_1().min_w_0().text_color(theme.muted);
        let row = row.on_click(cx.listener(move |this, _, _, cx| match is_open {
            Some(_) => this.toggle_box(key, cx),
            None => this.toggle_letter(key, cx),
        }));
        let button = Button::new(("whole-letter", key))
            .xsmall()
            .ghost()
            .icon(Icon::new(IconName::Info).text_color(theme.muted))
            .tooltip("Whole message")
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_letter(key, cx)));
        div().flex().items_center().gap_1().child(row).child(beside_text().child(button))
    }

    /// What came back for messages that are folded away: one line about it, or all of it in a box.
    pub(super) fn came_back(
        &self,
        index: usize,
        is_open: bool,
        space: Rems,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entries = self.transcript.entries();
        let key = entries[index].key;
        let messages = self.folded_messages(index, cx).filter_map(|place| {
            let entry = &entries[place];
            Some((entry.key, entry.item.asked()?))
        });
        let messages: Vec<_> = messages.collect();
        let all = messages.iter().flat_map(|(key, asked)| {
            asked.answers().iter().enumerate().map(move |(index, answer)| (*key, index, *asked, answer))
        });
        let all: Vec<_> = all.collect();
        let has_reply = all.iter().any(|(.., answer)| answer.is_reply);
        // Those who didn't answer are named only if nobody did.
        let said: Vec<_> = all.iter().filter(|(.., answer)| answer.is_reply == has_reply).collect();
        let others = said.iter().filter_map(|(_, _, asked, answer)| self.answering(asked, answer, theme, cx));
        let others: Vec<_> = others.collect();
        let more = said.first().map(|(.., answer)| &*answer.text).unwrap_or_default();
        let (before, mut after) =
            if has_reply { ("", " answered".to_owned()) } else { ("No answer from ", String::new()) };
        if !is_open {
            after = format!("{after}: {}", first_line(more));
        }
        let line = Named::new(before, &others, &after);
        let photo = others.first().map(|other| other.photo(theme, cx));
        let photo = photo.unwrap_or_else(|| subagent_icon().xsmall().into_any_element());
        let row = self.talk_line(key, photo, line, (!is_open).then_some(more), theme, cx);
        if !is_open {
            return row.into_any_element();
        }
        let is_one = all.len() == 1;
        let texts = all.iter().map(|(key, index, asked, answer)| {
            let text = answer_text(*key, *index, answer, theme, window, cx);
            let name = self.answering(asked, answer, theme, cx).filter(|_| !is_one);
            let state = if answer.is_reply { State::Answered(1, 1) } else { State::Answered(0, 1) };
            let name = name.map(|it| {
                let state = div().flex_none().text_color(theme.muted).child(state_in_words(state));
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(it.photo(theme, cx))
                    .child(it.label())
                    .child(state)
            });
            div().flex().flex_col().gap_1().children(name).child(text)
        });
        let texts =
            div().flex().flex_col().gap_3().px(space).pt_2().pb_2().children(texts.collect::<Vec<_>>());
        div().child(row.px(space - rems(0.5))).child(texts).into_any_element()
    }
}

fn answer_text(
    key: u64,
    index: usize,
    answer: &Answer,
    theme: Theme,
    window: &mut Window,
    cx: &mut App,
) -> TextView {
    let color = if answer.is_reply { theme.text } else { theme.muted };
    let id = SharedString::from(format!("asked-answer-{key}-{index}"));
    let style = theme.markdown(color, window);
    drawings::markdown(id, &answer.text, window, cx).style(style)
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
