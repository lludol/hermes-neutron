//! What holds for all chats. Their default models are in `defaults`.

use super::{SettingsView, card, choice};
use crate::{preferences::Preferences, theme::Theme};
use gpui::{Context, Div, prelude::*};
use gpui_kit::component::switch::Switch;

/// Whether the chats show what Hermes does.
pub fn steps(theme: Theme, cx: &mut Context<SettingsView>) -> Div {
    let preferences = Preferences::of(cx);
    let switch = Switch::new("steps").checked(preferences.shows_steps).on_change(cx.listener(
        move |_, shows_steps: &bool, _, cx| {
            Preferences::change(cx, |it| it.shows_steps = *shows_steps);
            cx.notify();
        },
    ));
    let about = "What Hermes does between its messages. Without it, a chat only says that Hermes works.";
    card(theme).child(choice("Show thoughts and tool calls", about, switch, theme))
}
