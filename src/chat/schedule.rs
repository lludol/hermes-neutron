//! Hermes asks before it saves a routine that it made up itself, or changes one. The user picks which to save.

use super::{ChatView, asking::Asking, card, visible};
use crate::{
    theme::{Theme, selectable, title_tooltip},
    transcript::{Prompt, PromptKind},
};
use gpui::{
    AnyElement, App, Context, Div, ElementId, FontWeight, ScrollHandle, SharedString, Window, div,
    prelude::*, rems,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    scroll::{Scrollbar, ScrollbarMode},
};
use std::collections::BTreeSet;

impl ChatView {
    /// Asks whether Hermes may save new routines, and which of them, or change one.
    pub(super) fn schedule_card(
        &self,
        prompt: &Prompt,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let PromptKind::Schedule { text, is_edit, jobs } = &prompt.kind else { return None };
        let (is_edit, jobs) = (*is_edit, jobs.as_deref());
        let is_busy = self.answering.is_some() || !self.is_ready();
        // The next prompt has other ids, so that it gets no click that was meant for this one.
        let id = |name: &str| SharedString::from(format!("{name}-{}", prompt.id));
        let title = match (is_edit, jobs) {
            (true, _) => "Hermes wants to change a routine",
            (false, Some([])) => "Hermes wants to add a routine",
            (false, _) => "Hermes wants to add routines",
        };
        let rows = jobs.unwrap_or_default().iter().map(|routine| {
            let key = (prompt.id.clone(), routine.index);
            let label = SharedString::from(format!("{}. {}", routine.index, visible(&routine.label)));
            let checkbox = Checkbox::new(id(&format!("routine-{}", routine.index)))
                .small()
                .checked(!self.unticked.contains(&key))
                .disabled(is_busy)
                .accessibility_label(label.clone())
                .child(div().truncate().child(label.clone()))
                .on_click(cx.listener(move |this, is_ticked: &bool, _, cx| {
                    match is_ticked {
                        true => this.unticked.remove(&key),
                        false => this.unticked.insert(key.clone()),
                    };
                    cx.notify();
                }));
            div().id(id(&format!("row-{}", routine.index))).tooltip(title_tooltip(label)).child(checkbox)
        });
        let rows = rows.collect::<Vec<_>>();
        // To refuse comes last, and not between two ways to agree.
        let mut choices = prompt.choices.iter().collect::<Vec<_>>();
        choices.sort_by_key(|choice| *choice == "deny");
        let buttons = choices.into_iter().map(|choice| {
            let (label, tooltip) = choice_label(choice, is_edit);
            let can_choose = !is_busy && prompt.approval(choice, &self.unticked).is_some();
            let button =
                Button::new(id(choice)).small().max_w_full().label(label.to_owned()).disabled(!can_choose);
            let button = if choice == "once" { button.primary() } else { button.outline() };
            let (prompt, choice) = (prompt.clone(), choice.clone());
            button.when_some(tooltip, |button, tooltip| button.tooltip(tooltip)).on_click(cx.listener(
                move |this, _, _, cx| {
                    // A second click must not agree to the card that comes next.
                    let is_meant = choice == "deny" || this.shown_question.is_seen(&prompt.id);
                    if is_meant && let Some(answer) = prompt.approval(&choice, &this.unticked) {
                        this.answer(&prompt, "approval.respond", answer, cx);
                    }
                },
            ))
        });
        let buttons = div().flex().flex_wrap().gap_2().children(buttons.collect::<Vec<_>>());
        let can_agree = prompt.approval("once", &BTreeSet::new()).is_some();
        let note = "This app can't show all of what Hermes wants, so you can only refuse it here.";
        let answers = div()
            .flex()
            .flex_col()
            .gap_3()
            .when(!can_agree, |it| it.child(div().text_xs().text_color(theme.muted).child(note)))
            .child(buttons);
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(selectable(id("text"), visible(text)))
            .when(!rows.is_empty(), |it| it.child(div().flex().flex_col().gap_2().children(rows)));
        let title = div().font_weight(FontWeight::SEMIBOLD).child(title);
        if text.trim().is_empty() {
            let card = card(theme.highlight).flex().flex_col().gap_3().child(title).child(answers);
            return Some(card.into_any_element());
        }
        let asking = Asking {
            id: id("schedule"),
            color: theme.highlight,
            title,
            content,
            most: rems(20.),
            answers: answers.into_any_element(),
        };
        Some(asking.draw(window, cx).into_any_element())
    }
}

/// What a button of the question about routines says, and its tooltip. What Hermes stops to ask about are only
/// new ones that write to the user.
fn choice_label(choice: &str, is_edit: bool) -> (&str, Option<&'static str>) {
    match (choice, is_edit) {
        ("once", true) => ("Change", None),
        ("deny", true) => ("Don't change", None),
        ("once", false) => ("Save", None),
        ("deny", false) => ("Don't save", None),
        ("session", false) => (
            "Always save in this chat",
            Some("Saves now, and later new routines of this chat without asking, if they only message you"),
        ),
        ("always", false) => (
            "Always save",
            Some("Saves now, and later new routines of all chats without asking, if they only message you"),
        ),
        (other, _) => (other, None),
    }
}

/// Something that scrolls if it is high, or if there is little space. The bar is always there then, so that nobody agrees to what is below
/// without knowing of it. It is in the space of the card, beside the text.
pub(super) fn scroll_area(
    id: SharedString,
    content: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let handle = window.use_keyed_state(id.clone(), cx, |_, _| ScrollHandle::new()).read(cx).clone();
    let bar = Scrollbar::vertical(&handle).id((ElementId::from(id.clone()), "bar"));
    let area = div().id(id).min_h_0().overflow_y_scroll().track_scroll(&handle);
    div()
        .relative()
        .mr(rems(-0.75))
        .min_h(rems(3.))
        .max_h(rems(20.))
        .flex()
        .flex_col()
        .child(area.child(div().pr_3().child(content)))
        .child(div().absolute().inset_0().child(bar.mode(ScrollbarMode::Always)))
}

#[cfg(test)]
mod tests {
    use super::choice_label;

    #[test]
    fn buttons_say_what_happens_to_the_routines() {
        let labels = |is_edit| ["once", "session", "always", "deny"].map(|it| choice_label(it, is_edit).0);
        assert_eq!(labels(false), ["Save", "Always save in this chat", "Always save", "Don't save"]);
        assert_eq!([labels(true)[0], labels(true)[3]], ["Change", "Don't change"]);
        // Only what goes beyond this card needs more words.
        let has_tooltip = |choice| choice_label(choice, false).1.is_some();
        assert_eq!(["once", "session", "always", "deny"].map(has_tooltip), [false, true, true, false]);
    }
}
