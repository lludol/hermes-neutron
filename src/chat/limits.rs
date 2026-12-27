//! The status line below the message box: how much of the plan is used, for the model of the chat, and at its end how full the
//! context of the chat is.

use super::{
    ChatView,
    space::{BELOW, STATUS},
};
use crate::{
    limits::{Key, Limits, Why},
    theme::Theme,
};
use gpui::{Context, Div, Window, div, prelude::*, rems};

impl ChatView {
    fn limits_key(&self) -> Key {
        (self.key.machine.clone(), self.key.profile.clone())
    }

    /// Has the limits read again if they are too old for this.
    pub fn ask_limits(&self, why: Why, cx: &mut Context<Self>) {
        let Some(choice) = self.model.wanted.as_ref().or(self.model.current.as_ref()) else { return };
        let Some(session) = self.session.clone().filter(|_| self.gateway.is_some()) else { return };
        Limits::of(cx).update(cx, |limits, cx| {
            limits.want(self.limits_key(), &choice.provider, session, why, cx);
        });
    }

    /// Hands over what Hermes said about the models of the profile.
    pub(super) fn limits_arrived(&self, answer: &serde_json::Value, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        Limits::of(cx).update(cx, |limits, cx| limits.heard(self.limits_key(), answer, session, cx));
    }

    /// The status line below the message box. Without it, in a low tile, only the space below the box is left.
    pub(super) fn limits_line(
        &self,
        has_line: bool,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        // How wide it is is always followed, so that it is known once there is something to say.
        let place = div()
            .on_children_prepainted(self.follow_limits(cx))
            .h(if has_line { STATUS } else { BELOW })
            .flex_none()
            .px_1()
            .child(div().w_full());
        let Some(space) = self.sizes.limits.filter(|_| has_line) else { return place };
        let limits = Limits::of(cx);
        let usage = self.model.wanted.as_ref().or(self.model.current.as_ref()).and_then(|choice| {
            let usage = limits.read(cx).usage(&self.limits_key(), &choice.provider)?;
            usage.says(&choice.model).then(|| (usage.clone(), choice.model.clone()))
        });
        let gap = rems(1.).to_pixels(window.rem_size());
        let context = self.context_widths(window);
        // The limits have what the context leaves. Beside it, half a number would only confuse, so they are left out if
        // not even the shortest way fits.
        let line = usage.as_ref().and_then(|(usage, model)| {
            let left = |has_word| match context {
                Some((word, bare)) => space - gap - if has_word { word } else { bare },
                None => space,
            };
            usage.fit(model, left, window)
        });
        let has_word = match &line {
            Some(line) => line.has_word(),
            None => usage.is_none() && context.is_some_and(|(word, _)| word <= space),
        };
        let context = self.context_sign(has_word, theme, window, cx);
        let line = div().flex_1().min_w_0().children(line.map(|line| line.draw(theme)));
        place.child(div().h_full().flex().items_center().gap(gap).child(line).children(context))
    }
}
