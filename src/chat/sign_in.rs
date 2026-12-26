//! What a chat says if the provider of its model needs a new sign-in: a line at the message box, or a button on the card
//! of the turn that failed. Sending stays possible, since Hermes may know better by then.

use super::{ChatView, cards::card_button};
use crate::{
    sign_ins::{self, SignIns},
    theme::{Theme, icon_slot, title_tooltip},
};
use gpui::{Context, Div, SharedString, div, prelude::*, rems};
use gpui_kit::component::{Icon, IconName, Sizable, button::Button};

/// The entry that the chat stopped at, if a new sign-in for its provider is what is missing.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Renewal {
    key: u64,
    provider: SharedString,
}

impl ChatView {
    fn needs_sign_in(&self, provider: &str, cx: &mut Context<Self>) -> bool {
        SignIns::of(cx).read(cx).is_stale(&self.key.machine, &self.key.profile, provider)
    }

    /// Finds out whether the card of a failed turn offers a new sign-in. It does nothing if that stays the same.
    pub(super) fn update_renewal(&mut self, cx: &mut Context<Self>) {
        let failed = self.transcript.failed_provider().map(|(key, provider)| (key, provider.to_owned()));
        let renewal = failed
            .filter(|(_, provider)| self.needs_sign_in(provider, cx))
            .map(|(key, provider)| Renewal { key, provider: provider.into() });
        if self.renewal == renewal {
            return;
        }
        let old = std::mem::replace(&mut self.renewal, renewal);
        // The buttons of the card move.
        self.card_changes += 1;
        self.remeasure([&old, &self.renewal].map(|it| it.as_ref().map(|it| it.key)), cx);
    }

    /// The button on the card of this entry.
    pub(super) fn renew_button(&self, key: u64) -> Option<Button> {
        let renewal = self.renewal.as_ref().filter(|it| it.key == key)?;
        Some(self.how_to_renew(card_button("renew-failed", ""), renewal.provider.clone()))
    }

    /// Why that button is there. The failure can have another reason.
    pub(super) fn renew_note(&self, key: u64, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let renewal = self.renewal.as_ref().filter(|it| it.key == key)?;
        let title = sign_ins::title(&renewal.provider, cx);
        Some(div().text_xs().text_color(theme.muted).child(format!("{title}.")))
    }

    fn how_to_renew(&self, button: Button, provider: SharedString) -> Button {
        let (machine, profile) = (self.key.machine.clone(), self.key.profile.clone());
        sign_ins::renew_button(button, machine, provider, vec![profile])
    }

    /// The line in the box, unless the card above says it already.
    pub(super) fn sign_in_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let choice = self.model.wanted.as_ref().or(self.model.current.as_ref())?;
        let provider = choice.provider.clone();
        let is_said = self.renewal.as_ref().is_some_and(|it| it.provider == provider);
        if is_said || !self.needs_sign_in(&provider, cx) {
            return None;
        }
        let title = sign_ins::title(&provider, cx);
        let icon = Icon::new(IconName::TriangleAlert).xsmall();
        let text = div()
            .id("sign-in")
            .flex_1()
            .flex_basis(rems(9.))
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .tooltip(title_tooltip(format!("{title}. Until then, messages may fail.").into()))
            .child(icon_slot().child(icon))
            .child(div().flex_1().min_w_0().truncate().child(title));
        let button = self.how_to_renew(Button::new("renew-sign-in").xsmall(), provider);
        let line = div().flex().flex_wrap().items_center().gap_x_2().gap_y_1().px_2().text_xs();
        // In a narrow tile, the button is below the text.
        Some(line.text_color(theme.warning).child(text).child(div().flex_none().child(button)))
    }
}
