//! What Hermes warns of, as a line above the message box: `warnings`.

use super::{ChatView, remove};
use crate::{
    theme::{Theme, icon_slot, title_tooltip},
    transcript::Event,
    warnings::{self, Level, Place, Warnings},
};
use gpui::{Context, Div, div, prelude::*};
use gpui_kit::component::{Icon, IconName, Sizable};

impl ChatView {
    /// Where Hermes says something to this chat.
    pub fn place(&self) -> Place {
        Place {
            machine: self.key.machine.clone(),
            profile: self.key.profile.clone(),
            chat: self.session_id.clone(),
        }
    }

    /// Says whether the event was only a warning, which isn't a part of the chat.
    pub(super) fn hear_warning(&self, event: &Event, cx: &mut Context<Self>) -> bool {
        let is_ours = warnings::is_ours(&event.kind);
        if is_ours {
            let place = self.place();
            Warnings::of(cx).update(cx, |all, cx| all.hear(&event.kind, &event.payload, &place, cx));
        }
        is_ours
    }

    pub(super) fn warning_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let warning = Warnings::of(cx).read(cx).line(&self.place())?.clone();
        let (icon, color) = match warning.level {
            Level::Error => (IconName::CircleX, theme.error),
            Level::Warning => (IconName::TriangleAlert, theme.warning),
            Level::Success => (IconName::Check, theme.success),
            Level::Info => (IconName::Info, theme.muted),
        };
        let text = div()
            .id("warning")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .tooltip(title_tooltip(warning.detail.clone()))
            .child(icon_slot().child(Icon::new(icon).xsmall()))
            .child(div().flex_1().min_w_0().truncate().child(warning.text.clone()));
        let hide = remove("hide-warning").tooltip("Hide");
        let hide = hide.on_click(cx.listener(move |_, _, _, cx| {
            Warnings::of(cx).update(cx, |all, cx| all.hide(&warning, cx));
        }));
        let line = div().flex().items_center().gap_2().px_2().text_xs();
        Some(line.text_color(color).child(text).child(div().flex_none().child(hide)))
    }
}
