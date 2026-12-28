//! What holds for all chats. Their default models are in `defaults`.

use super::{SettingsView, card, choice};
use crate::{preferences::Preferences, theme::Theme};
use gpui::{Context, Div, div, prelude::*};
use gpui_kit::component::switch::Switch;

/// What the chats and groups show.
pub fn shown(theme: Theme, cx: &mut Context<SettingsView>) -> Div {
    let preferences = Preferences::of(cx);
    let switch = Switch::new("steps").checked(preferences.shows_steps).on_change(cx.listener(
        move |_, shows_steps: &bool, _, cx| {
            Preferences::change(cx, |it| it.shows_steps = *shows_steps);
            cx.notify();
        },
    ));
    let about = "What Hermes does between its messages. Without it, a chat only says that Hermes works.";
    let steps = choice("Show thoughts and tool calls", about, switch, theme);
    let switch = Switch::new("read-aloud").checked(preferences.offers_reading_aloud).on_change(cx.listener(
        move |_, offers_reading_aloud: &bool, _, cx| {
            Preferences::change(cx, |it| it.offers_reading_aloud = *offers_reading_aloud);
            cx.notify();
        },
    ));
    let about = "Below an answer, under the pointer, if Hermes and this computer can read aloud.";
    let aloud = choice("Button to read answers aloud", about, switch, theme);
    let line = div().border_b_1().border_color(theme.border);
    card(theme).flex().flex_col().gap_3().child(steps).child(line).child(aloud)
}
