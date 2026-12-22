//! The question before something can't be taken back.

use gpui::{App, SharedString, Window, div, prelude::*};
use gpui_kit::component::{WindowExt, button::ButtonVariant};

/// Asks in a dialog, and calls `act` if the user agrees. Enter and Escape cancel.
pub fn confirm(
    title: &'static str,
    text: impl Into<SharedString>,
    agree: &'static str,
    window: &mut Window,
    cx: &mut App,
    act: impl Fn(&mut App) + Clone + 'static,
) {
    let text = text.into();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let act = act.clone();
        dialog
            .confirm()
            .centered()
            .p_6()
            .title(div().text_xl().child(title))
            .description(text.clone())
            .ok_text(agree)
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                act(cx);
                true
            })
    });
}
