//! What Hermes and the app may do on this computer.

use super::{SettingsEvent, SettingsView, card, choice, section};
use crate::{device, preferences::Preferences, theme::Theme};
use gpui::{Context, Div, div, prelude::*};
use gpui_kit::component::switch::Switch;

/// Whether Hermes gets to know this computer. It is missing where Hermes can't use it.
pub fn access(theme: Theme, cx: &mut Context<SettingsView>) -> Option<Div> {
    let preferences = Preferences::of(cx);
    device::is_supported().then(|| {
        let switch = Switch::new("computer").checked(preferences.offers_computer).on_change(cx.listener(
            move |_, offers_computer: &bool, _, cx| {
                Preferences::change(cx, |it| it.offers_computer = *offers_computer);
                cx.emit(SettingsEvent::ComputerSwitched);
                cx.notify();
            },
        ));
        let about = "Hermes then knows this computer's name and system, and your user name and home folder, in \
            all chats. A chat can run commands or use the screen only after you allow it there. If you turn this off, chats that \
            knew it may keep that.";
        card(theme).child(choice("Let Hermes ask for this computer", about, switch, theme))
    })
}

/// What the desktop is told.
pub fn notifications(theme: Theme, cx: &mut Context<SettingsView>) -> Div {
    let preferences = Preferences::of(cx);
    let switch = Switch::new("notifications").checked(preferences.notifies).on_change(cx.listener(
        move |_, notifies: &bool, _, cx| {
            Preferences::change(cx, |it| it.notifies = *notifies);
            cx.notify();
        },
    ));
    let about = "Tell the desktop when a routine has a new result";
    let results = choice("Results of routines", about, switch, theme);
    let text = preferences.notifies.then(|| {
        let switch = Switch::new("notification-text").checked(preferences.notifies_text).on_change(
            cx.listener(move |_, notifies_text: &bool, _, cx| {
                Preferences::change(cx, |it| it.notifies_text = *notifies_text);
                cx.notify();
            }),
        );
        let about = "It can be seen on the lock screen. Without it, a notification only says “New result”.";
        choice("Show the start of the result", about, switch, theme)
    });
    let line = text.is_some().then(|| div().border_b_1().border_color(theme.border));
    let card = card(theme).flex().flex_col().gap_3().child(results).children(line).children(text);
    div().flex().flex_col().gap_4().child(section("Notifications", None, theme)).child(card)
}
