//! What the app asks in a dialog: whether something that can't be taken back is meant, and for a name.

use gpui::{App, SharedString, Window, div, prelude::*};
use gpui_kit::component::{
    WindowExt,
    button::ButtonVariant,
    input::{Input, InputState},
};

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

/// Asks for a name in a dialog, and calls `act` with it. Enter agrees, and Escape cancels.
pub fn name(
    title: &'static str,
    old: SharedString,
    agree: &'static str,
    window: &mut Window,
    cx: &mut App,
    act: impl Fn(String, &mut App) + Clone + 'static,
) {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name").default_value(old));
    let field = input.clone();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (act, input) = (act.clone(), field.clone());
        dialog
            .confirm()
            .centered()
            .p_6()
            .title(div().text_xl().child(title))
            .child(div().pt_2().child(Input::new(&field)))
            .ok_text(agree)
            .on_ok(move |_, _, cx| {
                let name = input.read(cx).value().split_whitespace().collect::<Vec<_>>().join(" ");
                // Without a name, the dialog stays.
                if !name.is_empty() {
                    act(name.clone(), cx);
                }
                !name.is_empty()
            })
    });
    input.update(cx, |input, cx| {
        input.focus(window, cx);
        input.select_all(window, cx);
    });
}
