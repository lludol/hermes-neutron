//! The line below the message box: how much of the plan is used, for the model of the chat, and at its end how full the
//! context of the chat is.

use super::{ChatView, space::Wants};
use crate::{
    limits::{Key, Limits, Why},
    theme::Theme,
};
use gpui::{Context, Div, Pixels, Window, div, prelude::*, rems};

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

    /// It is in the space that is below the message box anyway, so nothing moves when it comes or goes.
    pub(super) fn limits_line(
        &self,
        wants: Wants,
        queue: Pixels,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        // How wide it is is always followed, so that it is known once there is something to say.
        let place = div()
            .on_children_prepainted(self.follow_limits(cx))
            .h(rems(1.))
            .flex_none()
            .px_2()
            .child(div().w_full());
        let has_space = self.sizes.has_limits(wants, queue, window.rem_size());
        let Some(space) = self.sizes.limits.filter(|_| has_space) else { return place };
        let limits = Limits::of(cx);
        let usage = self.model.wanted.as_ref().or(self.model.current.as_ref()).and_then(|choice| {
            let usage = limits.read(cx).usage(&self.limits_key(), &choice.provider)?;
            Some((usage.clone(), choice.model.clone()))
        });
        let gap = rems(1.).to_pixels(window.rem_size());
        let widths = usage.as_ref().and_then(|(usage, model)| usage.widths(model, window));
        let rest = space - widths.map_or(Pixels::ZERO, |(whole, _)| whole + gap);
        let context = self.context_sign(rest, space, theme, window, cx);
        let (context, width) =
            context.map_or((None, Pixels::ZERO), |(sign, width)| (Some(sign), width + gap));
        let space = space - width;
        // Beside the context, half a number would only confuse.
        let fits = context.is_none() || widths.is_some_and(|(_, least)| least <= space);
        let line = usage.filter(|_| fits);
        let line = line.and_then(|(usage, model)| usage.draw(&model, space, theme, window));
        let line = div().flex_1().min_w_0().children(line);
        place.child(div().h_full().flex().items_center().gap(gap).child(line).children(context))
    }
}
